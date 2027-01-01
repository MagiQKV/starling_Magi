//! P3 riding and transfer, P9 server authority and K14 server turn capabilities, over local adapters.
#[cfg(test)]
mod tests {
    use super::super::actors::{ActorRef, ActorResolveError, Actors, Located};
    use super::super::server_facts::ServerFacts;
    use super::super::transfer::{
        CommitStep, CommittedNode, CommittedTransfer, DRAGON_PART_COUNT, NodeKind, OpenScopes,
        PlanNode, PlayerRecordHome, PlayerRecordHomes, PlayerRecordTransit, PlayerTransitTicket,
        PlayerTransitUndo, PublishQueue, RelativePose, StagedTransitPackets, TransferBoundary,
        TransferCause, TransferCommitOperand, TransferIntent, TransferOutcome, TransferOuterSteps,
        TransferPlan, TransferPublicationLedger, TransferPublisher, TransferRefusal,
        TransferVetoResult, TransitPacket, admit_and_commit, rebuild_tags_for_restore_from,
    };
    use crate::teleport_transition::{Pose, Transition};
    use mod_api::__private::entity_types as vt;
    use mod_api::{EntityId, EntityTypeKey, PlayerRecord};
    use std::collections::HashMap;
    use std::num::NonZeroU32;
    use sunrise_core::LevelKey;
    use sunrise_core::geometry::{Aabb, Vec3};
    use sunrise_core::java_hash_set::JavaHashSet;
    use sunrise_core::nbt::{JavaString, Tag};
    use sunrise_core::position::BlockPos;
    use sunrise_items::items::ItemStack;
    use sunrise_sim::lan::PlayerKey;
    use sunrise_sim::lan::player_record::{BodyGuard, PlayerBody};
    use sunrise_sim::lan::track::ConnIncarnation;
    use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase, RemovalReason};
    use sunrise_sim::store::classes_generated::{LivingEntityC, kind_spec};
    use sunrise_sim::store::cold::ColdBase;
    use sunrise_sim::store::departures::DepartureEvent;
    use sunrise_sim::store::entity_store::{EntityStore, FamilyBody, Notice, PlayerSyncedBody};
    use sunrise_sim::store::key::EntityKey;
    use sunrise_sim::store::level_lifetime::{
        CloseRefused, LevelInstance, LevelLifetime, LevelLives, LevelRegistryPin, PinMiss,
    };
    use sunrise_sim::store::occupant::ServerOccupant;
    use sunrise_sim::store::owner::{DirectoryEntry, PartAlias, ServerDirectory, ServerTarget};
    use sunrise_sim::store::riding::{RideRefusal, RideRules, RideUndo, RidingGraph};
    use sunrise_sim::store::riding_authority::{
        ControlFacts, MoveFacts, MoveSim, MoveSimRule, Side, can_simulate_movement, move_sim,
    };
    use sunrise_sim::store::sim_caps::{
        ClientSide, LocalFx, Retire, RetireReason, ServerOutcomes, ServerSide, TurnCx, WorldRead,
    };
    use sunrise_sim::store::synced::types::Changed;

    type Store = EntityStore<ServerOccupant>;

    fn ent(slot: u32) -> ServerOccupant {
        ServerOccupant::Entity(EntityKey::from_parts(slot, 1))
    }

    fn ent_gen(slot: u32, generation: u32) -> ServerOccupant {
        ServerOccupant::Entity(EntityKey::from_parts(slot, generation))
    }

    fn body(index: u32, guard: u64) -> PlayerBody {
        PlayerBody {
            key: PlayerKey::from_parts(index, NonZeroU32::MIN),
            guard: BodyGuard::new(guard).unwrap(),
        }
    }

    fn player(index: u32) -> ServerOccupant {
        ServerOccupant::Player(body(index, 1))
    }

    fn js(text: &str) -> JavaString {
        JavaString::from(text)
    }

    fn grown_a_and_p() -> JavaHashSet<JavaString> {
        let mut set = JavaHashSet::default();
        set.extend(["a", "p"].map(js));
        let fillers: Vec<JavaString> = (0..11).map(|i| js(&format!("filler{i}"))).collect();
        set.extend(fillers.iter().cloned());
        for filler in &fillers {
            assert!(set.remove(filler));
        }
        set
    }

    fn order(set: &JavaHashSet<JavaString>) -> Vec<String> {
        set.iter().map(JavaString::to_string_lossy).collect()
    }

    struct Rules {
        side: Side,
        seat_limit: usize,
        can_ride: bool,
        same_level: bool,
        accepts: bool,
    }

    fn rules(side: Side) -> Rules {
        Rules {
            side,
            seat_limit: usize::MAX,
            can_ride: true,
            same_level: true,
            accepts: true,
        }
    }

    impl RideRules<ServerOccupant> for Rules {
        fn side(&self) -> Side {
            self.side
        }

        fn is_player(&self, o: ServerOccupant) -> bool {
            o.player().is_some()
        }

        fn same_level(&self, _rider: ServerOccupant, _vehicle: ServerOccupant) -> bool {
            self.same_level
        }

        fn accepts_passengers(&self, _vehicle: ServerOccupant) -> bool {
            self.accepts
        }

        fn can_ride(&self, _rider: ServerOccupant, _vehicle: ServerOccupant) -> bool {
            self.can_ride
        }

        fn can_add_passenger(
            &self,
            graph: &RidingGraph<ServerOccupant>,
            vehicle: ServerOccupant,
            _rider: ServerOccupant,
        ) -> bool {
            graph.passengers_of(vehicle).len() < self.seat_limit
        }
    }

    #[test]
    fn the_server_seats_a_player_ahead_of_a_non_player_first_passenger() {
        let (boat, mob, first, second) = (ent(1), ent(2), player(0), player(1));
        let mut server = RidingGraph::new();
        let server_rules = rules(Side::Server);
        server
            .start_riding(mob, boat, false, &server_rules)
            .unwrap();
        let undo = server
            .start_riding(first, boat, false, &server_rules)
            .unwrap();
        assert_eq!(
            undo,
            RideUndo {
                rider: first,
                was: None,
                state: None
            }
        );
        assert_eq!(server.passengers_of(boat), [first, mob]);
        assert_eq!(
            (server.seat_of(first), server.seat_of(mob)),
            (Some(0), Some(1))
        );
        server
            .start_riding(second, boat, false, &server_rules)
            .unwrap();
        assert_eq!(server.passengers_of(boat), [first, mob, second]);
        let mut client = RidingGraph::new();
        let client_rules = rules(Side::Client);
        client
            .start_riding(mob, boat, false, &client_rules)
            .unwrap();
        client
            .start_riding(first, boat, false, &client_rules)
            .unwrap();
        assert_eq!(client.passengers_of(boat), [mob, first]);
    }

    #[test]
    fn a_ride_is_refused_for_a_self_a_cycle_a_second_vehicle_or_a_closed_seat() {
        let (a, b, c) = (ent(1), ent(2), ent(3));
        let open = rules(Side::Server);
        let mut graph = RidingGraph::new();
        assert_eq!(
            graph.start_riding(a, a, false, &open),
            Err(RideRefusal::SelfRide)
        );
        graph.start_riding(a, b, false, &open).unwrap();
        graph.start_riding(b, c, false, &open).unwrap();
        assert_eq!(
            graph.start_riding(c, a, false, &open),
            Err(RideRefusal::Cycle)
        );
        assert_eq!(
            graph.start_riding(a, c, false, &open),
            Err(RideRefusal::AlreadyRiding)
        );
        let elsewhere = Rules {
            same_level: false,
            ..rules(Side::Server)
        };
        assert_eq!(
            graph.start_riding(ent(9), a, false, &elsewhere),
            Err(RideRefusal::DifferentLevel)
        );
        let full = Rules {
            seat_limit: 1,
            ..rules(Side::Server)
        };
        assert_eq!(
            graph.start_riding(ent(9), c, false, &full),
            Err(RideRefusal::Disallowed)
        );
        let shy = Rules {
            can_ride: false,
            ..rules(Side::Server)
        };
        assert_eq!(
            graph.start_riding(ent(9), a, false, &shy),
            Err(RideRefusal::Disallowed)
        );
        assert!(graph.start_riding(ent(9), a, true, &shy).is_ok());
        let closed = Rules {
            accepts: false,
            ..rules(Side::Server)
        };
        assert_eq!(
            graph.start_riding(ent(10), a, true, &closed),
            Err(RideRefusal::Disallowed)
        );
    }

    #[test]
    fn a_deep_chain_walks_to_its_root_and_a_ring_through_it_is_a_cycle() {
        let open = rules(Side::Server);
        let mut graph = RidingGraph::new();
        for slot in 2..=200 {
            graph
                .start_riding(ent(slot), ent(slot - 1), false, &open)
                .unwrap();
        }
        assert_eq!(graph.root_of(ent(40)), ent(1));
        assert!(graph.has_indirect_passenger(ent(1), ent(200)));
        assert!(!graph.has_indirect_passenger(ent(200), ent(1)));
        let below = graph.all_passengers_preorder(ent(1));
        assert_eq!((below.len(), below[0], below[198]), (199, ent(2), ent(200)));
        assert_eq!(
            graph.start_riding(ent(1), ent(200), false, &open),
            Err(RideRefusal::Cycle)
        );
    }

    #[test]
    fn a_jump_latch_is_consumed_once_and_dropped_with_the_last_rider_and_undone() {
        let (boat, mob) = (ent(1), ent(2));
        let open = rules(Side::Server);
        let mut graph = RidingGraph::new();
        assert!(!graph.latch_jump(boat, 50));
        graph.start_riding(mob, boat, false, &open).unwrap();
        assert!(!graph.latch_jump(boat, 0));
        assert!(graph.latch_jump(boat, 200));
        assert_eq!(graph.ride_state(boat).pending_jump(), Some(100));
        assert_eq!(graph.take_jump(boat), Some(100));
        assert_eq!(graph.take_jump(boat), None);
        assert!(graph.latch_jump(boat, 50));
        let undo = graph.stop_riding(mob).unwrap();
        assert_eq!(undo.was, Some((boat, 0)));
        assert_eq!(undo.state.unwrap().pending_jump(), Some(50));
        assert_eq!(graph.ride_state(boat).pending_jump(), None);
        graph.undo(undo);
        assert_eq!(graph.vehicle_of(mob), Some(boat));
        assert_eq!(graph.ride_state(boat).pending_jump(), Some(50));
    }

    #[test]
    fn a_controller_dismount_clears_the_latch_while_a_second_rider_stays_and_undo_restores_it() {
        let (boat, first, second) = (ent(1), player(0), player(1));
        let open = rules(Side::Server);
        let mut graph = RidingGraph::new();
        graph.start_riding(first, boat, false, &open).unwrap();
        graph.start_riding(second, boat, false, &open).unwrap();
        assert!(graph.latch_jump(boat, 70));
        let undo = graph.stop_riding(first).unwrap();
        assert_eq!(undo.was, Some((boat, 0)));
        assert_eq!(undo.state.unwrap().pending_jump(), Some(70));
        assert_eq!(graph.passengers_of(boat), [second]);
        assert_eq!(graph.ride_state(boat).pending_jump(), None);
        graph.undo(undo);
        assert_eq!(graph.passengers_of(boat), [first, second]);
        assert_eq!(graph.ride_state(boat).pending_jump(), Some(70));
        let undo = graph.stop_riding(second).unwrap();
        assert_eq!(undo.state, None);
        assert_eq!(graph.ride_state(boat).pending_jump(), Some(70));
    }

    #[test]
    fn a_player_seated_ahead_of_a_mob_clears_its_latch_and_undo_restores_it() {
        let (boat, mob, rider) = (ent(1), ent(2), player(0));
        let open = rules(Side::Server);
        let mut graph = RidingGraph::new();
        graph.start_riding(mob, boat, false, &open).unwrap();
        assert!(graph.latch_jump(boat, 40));
        let undo = graph.start_riding(rider, boat, false, &open).unwrap();
        assert_eq!(graph.passengers_of(boat), [rider, mob]);
        assert_eq!(undo.state.unwrap().pending_jump(), Some(40));
        assert_eq!(graph.ride_state(boat).pending_jump(), None);
        graph.undo(undo);
        assert_eq!(graph.passengers_of(boat), [mob]);
        assert_eq!(graph.ride_state(boat).pending_jump(), Some(40));
    }

    #[test]
    fn a_replacement_slot_generation_never_inherits_an_edge_of_the_removed_one() {
        let (old_vehicle, old_rider) = (ent_gen(1, 1), ent_gen(2, 1));
        let (new_vehicle, new_rider) = (ent_gen(1, 2), ent_gen(2, 2));
        let open = rules(Side::Server);
        let mut graph = RidingGraph::new();
        graph
            .start_riding(old_rider, old_vehicle, false, &open)
            .unwrap();
        assert_eq!(graph.vehicle_of(new_rider), None);
        assert_eq!(graph.seat_of(new_rider), None);
        assert!(!graph.is_passenger(new_rider));
        assert!(!graph.has_passengers(new_vehicle));
        assert!(graph.passengers_of(new_vehicle).is_empty());
        assert_eq!(graph.root_of(new_rider), new_rider);
        assert!(!graph.has_indirect_passenger(new_vehicle, new_rider));
        assert_eq!(graph.vehicle_of(old_rider), Some(old_vehicle));
        assert_eq!(graph.passengers_of(old_vehicle), [old_rider]);
        graph
            .start_riding(new_rider, new_vehicle, false, &open)
            .unwrap();
        assert_eq!(graph.vehicle_of(new_rider), Some(new_vehicle));
        assert_eq!(graph.passengers_of(new_vehicle), [new_rider]);
        assert_eq!(graph.vehicle_of(old_rider), None);
        assert!(graph.passengers_of(old_vehicle).is_empty());
    }

    #[test]
    fn ejecting_every_passenger_undoes_to_the_exact_seats() {
        let (boat, a, b, c) = (ent(1), ent(2), ent(3), ent(4));
        let open = rules(Side::Client);
        let mut graph = RidingGraph::new();
        for rider in [a, b, c] {
            graph.start_riding(rider, boat, false, &open).unwrap();
        }
        let undos = graph.eject_passengers(boat);
        assert_eq!(undos.iter().map(|u| u.rider).collect::<Vec<_>>(), [c, b, a]);
        assert!(!graph.has_passengers(boat));
        for undo in undos.into_iter().rev() {
            graph.undo(undo);
        }
        assert_eq!(graph.passengers_of(boat), [a, b, c]);
        let detached = graph.detach_all(b);
        assert_eq!(graph.passengers_of(boat), [a, c]);
        for undo in detached.into_iter().rev() {
            graph.undo(undo);
        }
        assert_eq!(graph.passengers_of(boat), [a, b, c]);
    }

    #[derive(Debug, PartialEq)]
    enum Event {
        Stage(ActorRef),
        Veto,
        Publish,
        Release(TransferRefusal),
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum PublishPhase {
        TransitPackets,
        Notices,
        Departures,
        PostTeleport,
    }

    type CloseProbe = (
        PublishPhase,
        Result<LevelLifetime, CloseRefused>,
        Result<LevelLifetime, CloseRefused>,
    );

    struct PublishedSummary {
        from: LevelLifetime,
        to: LevelLifetime,
        included: Vec<u16>,
        commit_order: Vec<CommitStep>,
        excluded: Vec<(u16, TransferRefusal)>,
        dest_occupants: Vec<ServerOccupant>,
        dest_ids: Vec<Option<EntityId>>,
        dest_part_ids: Vec<Vec<EntityId>>,
        uuids: Vec<u128>,
        dest_poses: Vec<Pose>,
        relative_poses: Vec<Option<RelativePose>>,
        saved_health: Option<f32>,
        root_tags: JavaHashSet<JavaString>,
        source_notices: Vec<Notice<ServerOccupant>>,
        dest_notices: Vec<Notice<ServerOccupant>>,
        departures: Vec<DepartureEvent>,
        transit_outbox: Vec<StagedTransitPackets>,
        publish_phases: Vec<PublishPhase>,
        close_probes: Vec<CloseProbe>,
        pins_after_publish: (Option<u32>, Option<u32>),
    }

    impl PublishedSummary {
        /// Where plan node `plan_index` sits in the published (vanilla post-order) node lists.
        fn slot(&self, plan_index: u16) -> usize {
            self.included
                .iter()
                .position(|&index| index == plan_index)
                .expect("plan node published")
        }
    }

    struct TransferPublishSink<'a, 'q> {
        lives: &'a mut LevelLives,
        from: LevelLifetime,
        to: LevelLifetime,
        queue: &'a mut PublishQueue<'q>,
        publish_raises: &'a mut Option<TransferIntent>,
        phases: Vec<PublishPhase>,
        close_probes: Vec<CloseProbe>,
        transit_outbox: Vec<StagedTransitPackets>,
        source_notices: Vec<Notice<ServerOccupant>>,
        dest_notices: Vec<Notice<ServerOccupant>>,
        departures: Vec<DepartureEvent>,
        included: Vec<u16>,
        dest_occupants: Vec<ServerOccupant>,
        dest_ids: Vec<Option<EntityId>>,
        dest_part_ids: Vec<Vec<EntityId>>,
        uuids: Vec<u128>,
        dest_poses: Vec<Pose>,
        relative_poses: Vec<Option<RelativePose>>,
        saved_health: Option<f32>,
        root_tags: JavaHashSet<JavaString>,
    }

    impl TransferPublishSink<'_, '_> {
        fn record_phase(&mut self, phase: PublishPhase) {
            if self.phases.last() != Some(&phase) {
                self.phases.push(phase);
                let from_close = self.lives.close(self.from.instance);
                let to_close = self.lives.close(self.to.instance);
                self.close_probes.push((phase, from_close, to_close));
            }
        }
    }

    impl TransferPublisher for TransferPublishSink<'_, '_> {
        fn deliver_transit_packets(&mut self, packets: &[StagedTransitPackets]) {
            self.record_phase(PublishPhase::TransitPackets);
            self.transit_outbox.extend_from_slice(packets);
        }

        fn deliver_notices(
            &mut self,
            source: &[Notice<ServerOccupant>],
            dest: &[Notice<ServerOccupant>],
        ) {
            self.record_phase(PublishPhase::Notices);
            self.source_notices.extend_from_slice(source);
            self.dest_notices.extend_from_slice(dest);
        }

        fn deliver_departures(&mut self, departures: &[DepartureEvent]) {
            self.record_phase(PublishPhase::Departures);
            self.departures.extend_from_slice(departures);
        }

        fn post_teleport(&mut self, committed: &[CommittedNode]) {
            self.record_phase(PublishPhase::PostTeleport);
            for node in committed {
                self.included.push(node.plan_index);
                self.dest_occupants.push(node.dest_occupant);
                self.dest_ids.push(node.dest_id);
                self.dest_part_ids.push(node.dest_part_ids.clone());
                self.uuids.push(node.uuid);
                self.dest_poses.push(node.dest_pose);
                self.relative_poses.push(node.relative_pose);
                if node.plan_index == 0 {
                    self.saved_health = node.state.saved().get(&js("Health")).and_then(|tag| {
                        if let Tag::Float(h) = tag {
                            Some(f32::from_bits(*h))
                        } else {
                            None
                        }
                    });
                    self.root_tags = node.state.tags().clone();
                }
            }
            if let Some(next) = self.publish_raises.take() {
                self.queue.raise(next);
            }
        }
    }

    fn assert_pins_held_through_all_publish_hooks(done: &PublishedSummary) {
        let expected = [
            PublishPhase::TransitPackets,
            PublishPhase::Notices,
            PublishPhase::Departures,
            PublishPhase::PostTeleport,
        ];
        assert_eq!(done.publish_phases, expected);
        assert_eq!(done.close_probes.len(), expected.len());
        for (phase, from_close, to_close) in &done.close_probes {
            assert_eq!(
                *from_close,
                Err(CloseRefused::Busy { pins: 1 }),
                "source pin must stay held during {phase:?}"
            );
            assert_eq!(
                *to_close,
                Err(CloseRefused::Busy { pins: 1 }),
                "dest pin must stay held during {phase:?}"
            );
        }
        assert_eq!(done.pins_after_publish, (Some(0), Some(0)));
    }

    enum VetoAction {
        None,
        MutatePostVeto {
            health: f32,
            add_tag: &'static str,
            passenger_pos: Option<Vec3>,
        },
        Dismount(ServerOccupant),
        ReplacePlayerBody {
            old: PlayerBody,
            replacement: PlayerBody,
            vehicle: ServerOccupant,
        },
        SpawnDestCompetingUuid(u128),
        RevokePlayerTransit,
    }

    #[derive(Default)]
    struct TicketAdmitter {
        homes: PlayerRecordHomes,
        refuse_player_transit: bool,
        override_ticket: Option<PlayerTransitTicket>,
    }

    impl PlayerRecordTransit for TicketAdmitter {
        fn record_home(&self, key: PlayerKey) -> Option<PlayerRecordHome> {
            self.homes.record_home(key)
        }

        fn admit_player_transit(
            &mut self,
            source_body: PlayerBody,
            from: LevelLifetime,
            to: LevelLifetime,
            dest_pose: Pose,
        ) -> Option<PlayerTransitTicket> {
            if self.refuse_player_transit {
                return None;
            }
            if let Some(ticket) = self.override_ticket.take() {
                return Some(ticket);
            }
            self.homes
                .admit_player_transit(source_body, from, to, dest_pose)
        }

        fn settle_player_transit(&mut self, ticket: PlayerTransitTicket) {
            self.homes.settle_player_transit(ticket);
        }

        fn rollback_player_transit(&mut self, undo: PlayerTransitUndo) {
            self.homes.rollback_player_transit(undo);
        }
    }

    struct Steps {
        lives: LevelLives,
        directory: ServerDirectory,
        stores: Vec<Store>,
        next_id: u32,
        overworld: LevelLifetime,
        nether: LevelLifetime,
        scopes: OpenScopes,
        events: Vec<Event>,
        staged_to: Vec<LevelLifetime>,
        pin_misses: Vec<PinMiss>,
        close_probe: Option<LevelInstance>,
        close_result: Option<Result<LevelLifetime, CloseRefused>>,
        veto_root: bool,
        veto_excludes_index: Option<u16>,
        veto_raises: Option<TransferIntent>,
        publish_raises: Option<TransferIntent>,
        veto_action: VetoAction,
        transit: TicketAdmitter,
        completed: Vec<PublishedSummary>,
    }

    fn store_pair_mut(
        stores: &mut [Store],
        from: LevelInstance,
        to: LevelInstance,
    ) -> Option<(&mut Store, &mut Store)> {
        if from == to {
            return None;
        }
        let from_idx = stores.iter().position(|s| s.instance() == from)?;
        let to_idx = stores.iter().position(|s| s.instance() == to)?;
        if from_idx < to_idx {
            let (left, right) = stores.split_at_mut(to_idx);
            Some((&mut left[from_idx], &mut right[0]))
        } else {
            let (left, right) = stores.split_at_mut(from_idx);
            Some((&mut right[0], &mut left[to_idx]))
        }
    }

    impl Steps {
        fn new() -> Self {
            let mut lives = LevelLives::default();
            let overworld = lives.open(LevelKey::OVERWORLD);
            let nether = lives.open(LevelKey::NETHER);
            let stores = vec![Store::new(overworld), Store::new(nether)];
            Self {
                lives,
                directory: ServerDirectory::default(),
                stores,
                next_id: 500,
                overworld,
                nether,
                scopes: OpenScopes::default(),
                events: Vec::new(),
                staged_to: Vec::new(),
                pin_misses: Vec::new(),
                close_probe: None,
                close_result: None,
                veto_root: false,
                veto_excludes_index: None,
                veto_raises: None,
                publish_raises: None,
                veto_action: VetoAction::None,
                transit: TicketAdmitter::default(),
                completed: Vec::new(),
            }
        }

        fn open_level(&mut self, key: LevelKey) -> LevelLifetime {
            let lt = self.lives.open(key);
            self.stores.push(Store::new(lt));
            lt
        }

        fn store(&self, instance: LevelInstance) -> &Store {
            self.stores
                .iter()
                .find(|s| s.instance() == instance)
                .expect("level store")
        }

        fn store_mut(&mut self, instance: LevelInstance) -> &mut Store {
            self.stores
                .iter_mut()
                .find(|s| s.instance() == instance)
                .expect("level store")
        }

        fn drain_store_queues(&mut self) {
            for store in &mut self.stores {
                drop(store.notices_mut().drain_released());
                drop(store.departures_mut().drain_released());
            }
        }

        fn spawn_in(
            &mut self,
            lt: LevelLifetime,
            raw_id: u32,
            kind: EntityTypeKey,
            uuid: u128,
            pose: Pose,
            tags: JavaHashSet<JavaString>,
        ) -> ServerOccupant {
            self.spawn_with_parts_in(lt, raw_id, &[], kind, uuid, pose, tags)
        }

        fn spawn_with_parts_in(
            &mut self,
            lt: LevelLifetime,
            raw_id: u32,
            part_raw_ids: &[u32],
            kind: EntityTypeKey,
            uuid: u128,
            pose: Pose,
            tags: JavaHashSet<JavaString>,
        ) -> ServerOccupant {
            let pin = self.lives.pin(lt).expect("open level");
            let store_idx = self
                .stores
                .iter()
                .position(|s| s.instance() == lt.instance)
                .expect("level store");
            let mut base = EntityBase::new(
                EntityId::new(raw_id).unwrap(),
                kind,
                sunrise_sim::store::base::u128_to_uuid(uuid),
                pose.position,
                DEFAULT_MAX_AIR,
            );
            base.yaw = pose.rotation[0];
            base.pitch = pose.rotation[1];
            let bounds = Aabb::new(
                pose.position,
                pose.position.add_vector(Vec3::new(1.0, 1.0, 1.0)),
            );
            let part_ids: Vec<EntityId> = part_raw_ids
                .iter()
                .map(|&raw| EntityId::new(raw).unwrap())
                .collect();
            let mut edit = self.stores[store_idx].edit_server(&mut self.directory, pin);
            let key = edit
                .spawn_with_body_and_parts(
                    base,
                    ColdBase::with_tags(tags),
                    bounds,
                    FamilyBody::for_kind(kind),
                    &part_ids,
                    false,
                )
                .expect("server spawn");
            edit.commit().expect("root commit");
            ServerOccupant::Entity(key)
        }

        fn spawn_player_in(
            &mut self,
            lt: LevelLifetime,
            player_body: PlayerBody,
            uuid: u128,
            pose: Pose,
            tags: JavaHashSet<JavaString>,
        ) -> ServerOccupant {
            self.spawn_player_with_conn_in(
                lt,
                player_body,
                uuid,
                ConnIncarnation::from_u64(101).unwrap(),
                pose,
                tags,
            )
        }

        fn spawn_player_with_conn_in(
            &mut self,
            lt: LevelLifetime,
            player_body: PlayerBody,
            uuid: u128,
            conn: ConnIncarnation,
            pose: Pose,
            tags: JavaHashSet<JavaString>,
        ) -> ServerOccupant {
            let pin = self.lives.pin(lt).expect("open level");
            let store_idx = self
                .stores
                .iter()
                .position(|s| s.instance() == lt.instance)
                .expect("level store");
            let state = PlayerSyncedBody::with_health_and_cold(20.0, ColdBase::with_tags(tags))
                .with_pose(pose.position, pose.rotation[0], pose.rotation[1]);
            let mut edit = self.stores[store_idx].edit_server(&mut self.directory, pin);
            edit.register_player_body(player_body, state)
                .expect("register player body");
            edit.commit().expect("root commit");
            self.transit.homes.register(PlayerRecordHome {
                level: lt.instance,
                body: player_body,
                uuid,
                conn,
            });
            ServerOccupant::Player(player_body)
        }

        fn seat_in(&mut self, lt: LevelLifetime, rider: ServerOccupant, vehicle: ServerOccupant) {
            let pin = self.lives.pin(lt).expect("open level");
            let store_idx = self
                .stores
                .iter()
                .position(|s| s.instance() == lt.instance)
                .expect("level store");
            let mut edit = self.stores[store_idx].edit_server(&mut self.directory, pin);
            edit.start_riding(rider, vehicle, false, &rules(Side::Server))
                .expect("seat");
            edit.commit().expect("root commit");
        }

        fn run(&mut self, root: ActorRef) -> Vec<TransferOutcome> {
            let mut boundary = TransferBoundary::default();
            boundary.raise(intent_for(root, self.nether, at()));
            boundary.drain_at_outer_boundary(self)
        }
    }

    fn actor(raw: u32) -> ActorRef {
        ActorRef::Entity(EntityId::new(raw).unwrap())
    }

    fn uuid_of(raw: u32) -> u128 {
        1000 + u128::from(raw)
    }

    fn at() -> Transition {
        Transition {
            position: Vec3::new(0.0, 64.0, 0.0),
            relative: [false; 3],
            delta: [false; 3],
            rotation: None,
        }
    }

    fn intent_for(root: ActorRef, to: LevelLifetime, tr: Transition) -> TransferIntent {
        TransferIntent {
            root,
            to,
            at: tr,
            cause: TransferCause::Portal,
        }
    }

    fn intent_to(root: u32, to: LevelLifetime) -> TransferIntent {
        intent_for(actor(root), to, at())
    }

    impl TransferOuterSteps for Steps {
        fn open_scopes(&self) -> OpenScopes {
            self.scopes
        }

        fn stage(&mut self, intent: &TransferIntent) -> Option<TransferPlan> {
            self.events.push(Event::Stage(intent.root));
            self.staged_to.push(intent.to);
            let root_occupant = match intent.root {
                ActorRef::Entity(id) => {
                    match self
                        .store(self.overworld.instance)
                        .resolve_in(self.overworld.instance, id)?
                    {
                        ServerTarget::Entity(entry) => entry.occupant,
                        ServerTarget::Part(_) => return None,
                    }
                }
                ActorRef::Player(pb) => {
                    self.store(self.overworld.instance).player_body(pb)?;
                    ServerOccupant::Player(pb)
                }
                ActorRef::Part { .. } => return None,
            };
            let to = match self.lives.pin(intent.to) {
                Ok(pin) => pin,
                Err(miss) => {
                    self.pin_misses.push(miss);
                    return None;
                }
            };
            let from = self.lives.pin(self.overworld).ok()?;
            let source = self.store(self.overworld.instance);
            TransferPlan::stage_tree(from, to, source, intent.root, root_occupant, intent.at)
        }

        fn veto(
            &mut self,
            plan: &mut TransferPlan,
            queue: &mut PublishQueue<'_>,
        ) -> TransferVetoResult {
            self.events.push(Event::Veto);
            if let Some(instance) = self.close_probe {
                self.close_result = Some(self.lives.close(instance));
            }
            let from_lt = plan.from.lifetime();
            let to_lt = plan.to.lifetime();
            let root_occ = plan.nodes[0].occupant;
            let second_occ = plan.nodes.get(1).map(|n| n.occupant);
            match std::mem::replace(&mut self.veto_action, VetoAction::None) {
                VetoAction::None => {}
                VetoAction::MutatePostVeto {
                    health,
                    add_tag,
                    passenger_pos,
                } => {
                    let pin = self.lives.pin(from_lt).expect("open source");
                    let idx = self
                        .stores
                        .iter()
                        .position(|s| s.instance() == from_lt.instance)
                        .expect("source store");
                    let mut edit = self.stores[idx].edit_server(&mut self.directory, pin);
                    if let Some(mut synced) = edit.synced(root_occ)
                        && let Some(mut living) = synced.view::<LivingEntityC>()
                    {
                        living.set(LivingEntityC::DATA_HEALTH_ID, health);
                    }
                    if let Some(mut tags) = edit.tags(root_occ) {
                        tags.add(js(add_tag));
                    }
                    if let (Some(occ), Some(pos)) = (second_occ, passenger_pos) {
                        edit.set_position(occ, pos);
                    }
                    edit.commit().expect("veto edit commits");
                }
                VetoAction::Dismount(rider) => {
                    let pin = self.lives.pin(from_lt).expect("open source");
                    let idx = self
                        .stores
                        .iter()
                        .position(|s| s.instance() == from_lt.instance)
                        .expect("source store");
                    let mut edit = self.stores[idx].edit_server(&mut self.directory, pin);
                    assert!(edit.stop_riding(rider));
                    edit.commit().expect("veto dismount commits");
                }
                VetoAction::ReplacePlayerBody {
                    old,
                    replacement,
                    vehicle,
                } => {
                    let pin = self.lives.pin(from_lt).expect("open source");
                    let idx = self
                        .stores
                        .iter()
                        .position(|s| s.instance() == from_lt.instance)
                        .expect("source store");
                    let mut edit = self.stores[idx].edit_server(&mut self.directory, pin);
                    assert!(edit.stop_riding(ServerOccupant::Player(old)));
                    assert_eq!(edit.unregister_player_body(old), Ok(()));
                    assert_eq!(
                        edit.register_player_body(replacement, PlayerSyncedBody::with_health(20.0)),
                        Ok(())
                    );
                    edit.start_riding(
                        ServerOccupant::Player(replacement),
                        vehicle,
                        false,
                        &rules(Side::Server),
                    )
                    .expect("replacement player mounts");
                    edit.commit().expect("veto player replace commits");
                    self.transit
                        .homes
                        .replace_body(replacement.key, from_lt.instance, replacement);
                }
                VetoAction::SpawnDestCompetingUuid(uuid) => {
                    let dest_id = self.next_id;
                    self.next_id += 1;
                    self.spawn_in(
                        to_lt,
                        dest_id,
                        vt::ZOMBIE,
                        uuid,
                        Pose {
                            position: Vec3::ZERO,
                            rotation: [0.0, 0.0],
                        },
                        JavaHashSet::default(),
                    );
                }
                VetoAction::RevokePlayerTransit => {
                    self.transit.refuse_player_transit = true;
                }
            }
            if let Some(next) = self.veto_raises.take() {
                queue.raise(next);
            }
            if let Some(index) = self.veto_excludes_index {
                plan.exclude(index, TransferRefusal::Vetoed);
            }
            if self.veto_root {
                TransferVetoResult::Vetoed
            } else {
                TransferVetoResult::Allow
            }
        }

        fn commit_operand(
            &mut self,
            from: LevelLifetime,
            to: LevelLifetime,
        ) -> Option<TransferCommitOperand<'_>> {
            let (source, dest) = store_pair_mut(&mut self.stores, from.instance, to.instance)?;
            Some(TransferCommitOperand::new(
                source,
                dest,
                &mut self.directory,
                &self.lives,
                &mut self.transit,
                &mut self.next_id,
            ))
        }

        fn publish(&mut self, committed: &mut CommittedTransfer, queue: &mut PublishQueue<'_>) {
            self.events.push(Event::Publish);
            let from = committed.from();
            let to = committed.to();
            let commit_order = committed.commit_order().to_vec();
            let excluded = committed.excluded().to_vec();
            let mut sink = TransferPublishSink {
                lives: &mut self.lives,
                from,
                to,
                queue,
                publish_raises: &mut self.publish_raises,
                phases: Vec::new(),
                close_probes: Vec::new(),
                transit_outbox: Vec::new(),
                source_notices: Vec::new(),
                dest_notices: Vec::new(),
                departures: Vec::new(),
                included: Vec::new(),
                dest_occupants: Vec::new(),
                dest_ids: Vec::new(),
                dest_part_ids: Vec::new(),
                uuids: Vec::new(),
                dest_poses: Vec::new(),
                relative_poses: Vec::new(),
                saved_health: None,
                root_tags: JavaHashSet::default(),
            };
            committed.publish(&mut sink);
            let TransferPublishSink {
                phases,
                close_probes,
                transit_outbox,
                source_notices,
                dest_notices,
                departures,
                included,
                dest_occupants,
                dest_ids,
                dest_part_ids,
                uuids,
                dest_poses,
                relative_poses,
                saved_health,
                root_tags,
                ..
            } = sink;
            let pins_after_publish = (self.lives.pins(from.instance), self.lives.pins(to.instance));
            self.completed.push(PublishedSummary {
                from,
                to,
                included,
                commit_order,
                excluded,
                dest_occupants,
                dest_ids,
                dest_part_ids,
                uuids,
                dest_poses,
                relative_poses,
                saved_health,
                root_tags,
                source_notices,
                dest_notices,
                departures,
                transit_outbox,
                publish_phases: phases,
                close_probes,
                pins_after_publish,
            });
        }

        fn release(&mut self, _plan: TransferPlan, why: TransferRefusal) {
            self.events.push(Event::Release(why));
        }
    }

    fn default_pose() -> Pose {
        Pose {
            position: Vec3::new(10.0, 64.0, 10.0),
            rotation: [90.0, 0.0],
        }
    }

    #[test]
    #[should_panic(expected = "transfers drain only with no ActorScope or Edit open")]
    fn a_transfer_never_drains_inside_an_open_actor_scope() {
        let mut steps = Steps::new();
        steps.scopes = OpenScopes {
            actor_scopes: 1,
            edits: 0,
        };
        steps.run(actor(1));
    }

    #[test]
    #[should_panic(expected = "transfers drain only with no ActorScope or Edit open")]
    fn a_transfer_never_drains_inside_an_open_edit() {
        let mut steps = Steps::new();
        steps.scopes = OpenScopes {
            actor_scopes: 0,
            edits: 1,
        };
        steps.run(actor(1));
    }

    #[test]
    fn an_intent_raised_in_a_turn_waits_until_finish_returns() {
        let mut steps = Steps::new();
        let ow = steps.overworld;
        steps.spawn_in(
            ow,
            1,
            vt::ZOMBIE,
            uuid_of(1),
            default_pose(),
            JavaHashSet::default(),
        );
        let mut boundary = TransferBoundary::default();
        boundary.raise(intent_to(1, steps.nether));
        assert_eq!(boundary.len(), 1);
        assert_eq!((boundary.current_len(), boundary.next_len()), (1, 0));
        assert!(steps.events.is_empty());
        assert_eq!(
            boundary.drain_at_outer_boundary(&mut steps),
            [TransferOutcome::Completed { root: actor(1) }]
        );
        assert!(boundary.is_empty());
        assert_eq!(
            steps.events,
            [Event::Stage(actor(1)), Event::Veto, Event::Publish]
        );
        assert!(steps.store(steps.overworld.instance).is_empty());
        assert_eq!(steps.store(steps.nether.instance).len(), 1);
    }

    #[test]
    fn admission_captures_the_post_veto_state_and_the_rebuilt_tag_order() {
        let mut steps = Steps::new();
        let ow = steps.overworld;
        let tags = grown_a_and_p();
        assert_eq!(order(&tags), ["a", "p"]);
        let vehicle = steps.spawn_in(ow, 1, vt::ZOMBIE, uuid_of(1), default_pose(), tags);
        let rider = steps.spawn_in(
            ow,
            2,
            vt::CHICKEN,
            uuid_of(2),
            Pose {
                position: Vec3::new(11.0, 65.0, 10.0),
                rotation: [100.0, 30.0],
            },
            JavaHashSet::default(),
        );
        steps.seat_in(ow, rider, vehicle);
        steps.veto_action = VetoAction::MutatePostVeto {
            health: 7.0,
            add_tag: "vetoed",
            passenger_pos: Some(Vec3::new(12.0, 65.0, 10.0)),
        };
        assert_eq!(
            steps.run(actor(1)),
            [TransferOutcome::Completed { root: actor(1) }]
        );
        let done = &steps.completed[0];
        assert_eq!((done.from, done.to), (steps.overworld, steps.nether));
        assert_eq!(done.saved_health, Some(7.0));
        assert!(done.root_tags.contains(&js("vetoed")));
        let names = order(&done.root_tags);
        let at_pos = |name: &str| names.iter().position(|n| n == name).unwrap();
        assert!(at_pos("p") < at_pos("a"));
        assert_eq!(done.included, [1, 0]);
        let placed = done.relative_poses[done.slot(1)]
            .expect("passenger relative")
            .place(Pose {
                position: Vec3::new(100.0, 70.0, -5.0),
                rotation: [180.0, 10.0],
            });
        assert_eq!(
            (placed.position.x, placed.position.y, placed.position.z),
            (102.0, 71.0, -5.0)
        );
        assert_eq!(placed.rotation, [190.0, 40.0]);
        let dest_root = done.dest_occupants[done.slot(0)].entity_key().unwrap();
        let dest_tags = steps
            .store(steps.nether.instance)
            .cold(dest_root)
            .unwrap()
            .tags();
        let dest_names = order(dest_tags);
        let dest_at = |name: &str| dest_names.iter().position(|n| n == name).unwrap();
        assert!(dest_at("p") < dest_at("a"));
        assert!(dest_tags.contains(&js("vetoed")));
    }

    #[test]
    fn a_relative_pitch_is_clamped_on_its_own_after_the_vehicle_turns() {
        let mut steps = Steps::new();
        let ow = steps.overworld;
        let vehicle = steps.spawn_in(
            ow,
            1,
            vt::OAK_BOAT,
            uuid_of(1),
            Pose {
                position: Vec3::new(10.0, 64.0, 10.0),
                rotation: [0.0, -20.0],
            },
            JavaHashSet::default(),
        );
        let rider = steps.spawn_in(
            ow,
            2,
            vt::ZOMBIE,
            uuid_of(2),
            Pose {
                position: Vec3::new(10.0, 65.0, 10.0),
                rotation: [0.0, 80.0],
            },
            JavaHashSet::default(),
        );
        steps.seat_in(ow, rider, vehicle);
        let turned = Transition {
            position: Vec3::ZERO,
            relative: [false; 3],
            delta: [false; 3],
            rotation: Some([0.0, 10.0]),
        };
        let mut boundary = TransferBoundary::default();
        boundary.raise(intent_for(actor(1), steps.nether, turned));
        assert_eq!(
            boundary.drain_at_outer_boundary(&mut steps),
            [TransferOutcome::Completed { root: actor(1) }]
        );
        let done = &steps.completed[0];
        assert_eq!(done.dest_poses[done.slot(1)].rotation[1], 90.0);
    }

    #[test]
    fn the_source_tag_set_order_is_rebuilt_in_a_fresh_sixteen_bucket_set() {
        let source = grown_a_and_p();
        assert_eq!(order(&source), ["a", "p"]);
        let rebuilt = rebuild_tags_for_restore_from(&source);
        assert_eq!(order(&rebuilt), ["p", "a"]);
        assert_ne!(rebuilt, source);
        assert_eq!(source.len(), 2);
    }

    #[test]
    fn a_stale_root_is_dropped_and_a_vetoed_root_is_released() {
        let mut stale = Steps::new();
        assert_eq!(
            stale.run(actor(1)),
            [TransferOutcome::Dropped { root: actor(1) }]
        );
        assert_eq!(stale.events, [Event::Stage(actor(1))]);

        let mut vetoed = Steps::new();
        let ow = vetoed.overworld;
        vetoed.spawn_in(
            ow,
            1,
            vt::ZOMBIE,
            uuid_of(1),
            default_pose(),
            JavaHashSet::default(),
        );
        vetoed.veto_root = true;
        assert_eq!(
            vetoed.run(actor(1)),
            [TransferOutcome::Refused {
                root: actor(1),
                why: TransferRefusal::Vetoed
            }]
        );
        assert_eq!(
            vetoed.events,
            [
                Event::Stage(actor(1)),
                Event::Veto,
                Event::Release(TransferRefusal::Vetoed)
            ]
        );
        assert!(vetoed.completed.is_empty());
        assert_eq!(vetoed.store(ow.instance).len(), 1);
        assert_eq!(vetoed.lives.pins(vetoed.nether.instance), Some(0));
    }

    #[test]
    fn a_competing_uuid_admitted_in_the_destination_by_a_veto_refuses_the_root() {
        let mut steps = Steps::new();
        let ow = steps.overworld;
        steps.spawn_in(
            ow,
            1,
            vt::ZOMBIE,
            uuid_of(1),
            default_pose(),
            JavaHashSet::default(),
        );
        steps.veto_action = VetoAction::SpawnDestCompetingUuid(uuid_of(1));
        assert_eq!(
            steps.run(actor(1)),
            [TransferOutcome::Refused {
                root: actor(1),
                why: TransferRefusal::UuidOccupied
            }]
        );
        assert_eq!(
            steps.events,
            [
                Event::Stage(actor(1)),
                Event::Veto,
                Event::Release(TransferRefusal::UuidOccupied)
            ]
        );
        assert_eq!(steps.store(ow.instance).len(), 1);
        assert_eq!(steps.store(steps.nether.instance).len(), 1);
        assert_eq!(steps.lives.pins(steps.nether.instance), Some(0));
    }

    #[test]
    fn a_descendant_clash_excludes_only_that_subtree() {
        let mut steps = Steps::new();
        let ow = steps.overworld;
        let boat = steps.spawn_in(
            ow,
            1,
            vt::OAK_BOAT,
            uuid_of(1),
            default_pose(),
            JavaHashSet::default(),
        );
        let mob = steps.spawn_in(
            ow,
            2,
            vt::ZOMBIE,
            uuid_of(2),
            default_pose(),
            JavaHashSet::default(),
        );
        steps.seat_in(ow, mob, boat);
        steps.veto_action = VetoAction::SpawnDestCompetingUuid(uuid_of(2));
        assert_eq!(
            steps.run(actor(1)),
            [TransferOutcome::Completed { root: actor(1) }]
        );
        assert_eq!(steps.completed[0].included, [0]);
        assert_eq!(
            steps.completed[0].excluded,
            [(1, TransferRefusal::UuidOccupied)]
        );
        assert_eq!(steps.completed[0].uuids, [uuid_of(1)]);
        assert_eq!(steps.store(ow.instance).len(), 1);
        assert_eq!(steps.store(steps.nether.instance).len(), 2);
    }

    #[test]
    fn a_veto_can_remove_an_earlier_checked_passenger() {
        let mut steps = Steps::new();
        let ow = steps.overworld;
        let boat = steps.spawn_in(
            ow,
            1,
            vt::OAK_BOAT,
            uuid_of(1),
            default_pose(),
            JavaHashSet::default(),
        );
        let mob = steps.spawn_in(
            ow,
            2,
            vt::ZOMBIE,
            uuid_of(2),
            default_pose(),
            JavaHashSet::default(),
        );
        steps.seat_in(ow, mob, boat);
        steps.veto_excludes_index = Some(1);
        assert_eq!(
            steps.run(actor(1)),
            [TransferOutcome::Completed { root: actor(1) }]
        );
        assert_eq!(steps.completed[0].included, [0]);
        assert_eq!(steps.store(ow.instance).len(), 1);
        assert_eq!(steps.store(ow.instance).riding().vehicle_of(mob), None);
    }

    #[test]
    fn a_refused_player_transit_excludes_a_rider_and_refuses_a_root() {
        let mut rider_case = Steps::new();
        let ow = rider_case.overworld;
        let boat = rider_case.spawn_in(
            ow,
            1,
            vt::OAK_BOAT,
            uuid_of(1),
            default_pose(),
            JavaHashSet::default(),
        );
        let pb = body(0, 1);
        let rider =
            rider_case.spawn_player_in(ow, pb, uuid_of(2), default_pose(), JavaHashSet::default());
        rider_case.seat_in(ow, rider, boat);
        rider_case.transit.refuse_player_transit = true;
        assert_eq!(
            rider_case.run(actor(1)),
            [TransferOutcome::Completed { root: actor(1) }]
        );
        assert_eq!(rider_case.completed[0].included, [0]);
        assert_eq!(
            rider_case.completed[0].excluded,
            [(1, TransferRefusal::TransitRefused)]
        );
        assert!(rider_case.store(ow.instance).player_body(pb).is_some());

        let mut root_case = Steps::new();
        let ow = root_case.overworld;
        let pb = body(0, 1);
        root_case.spawn_player_in(ow, pb, uuid_of(1), default_pose(), JavaHashSet::default());
        root_case.transit.refuse_player_transit = true;
        assert_eq!(
            root_case.run(ActorRef::Player(pb)),
            [TransferOutcome::Refused {
                root: ActorRef::Player(pb),
                why: TransferRefusal::TransitRefused
            }]
        );
        assert!(root_case.store(ow.instance).player_body(pb).is_some());
    }

    #[test]
    fn an_intent_raised_by_publication_waits_for_the_next_drain() {
        let mut steps = Steps::new();
        let ow = steps.overworld;
        steps.spawn_in(
            ow,
            1,
            vt::ZOMBIE,
            uuid_of(1),
            default_pose(),
            JavaHashSet::default(),
        );
        steps.spawn_in(
            ow,
            3,
            vt::ZOMBIE,
            uuid_of(3),
            default_pose(),
            JavaHashSet::default(),
        );
        steps.publish_raises = Some(intent_to(3, steps.nether));
        let mut boundary = TransferBoundary::default();
        boundary.raise(intent_to(1, steps.nether));
        assert_eq!(
            boundary.drain_at_outer_boundary(&mut steps),
            [TransferOutcome::Completed { root: actor(1) }]
        );
        assert_eq!((boundary.current_len(), boundary.next_len()), (0, 1));
        assert_eq!(
            steps
                .events
                .iter()
                .filter(|e| matches!(e, Event::Stage(_)))
                .count(),
            1
        );
        assert_eq!(
            boundary.drain_at_outer_boundary(&mut steps),
            [TransferOutcome::Completed { root: actor(3) }]
        );
        assert!(boundary.is_empty());
        assert_eq!(steps.staged_to.len(), 2);
    }

    #[test]
    fn an_intent_raised_by_a_veto_waits_for_the_next_drain() {
        let mut steps = Steps::new();
        let ow = steps.overworld;
        steps.spawn_in(
            ow,
            1,
            vt::ZOMBIE,
            uuid_of(1),
            default_pose(),
            JavaHashSet::default(),
        );
        steps.spawn_in(
            ow,
            2,
            vt::ZOMBIE,
            uuid_of(2),
            default_pose(),
            JavaHashSet::default(),
        );
        steps.veto_raises = Some(intent_to(2, steps.nether));
        let mut boundary = TransferBoundary::default();
        boundary.raise(intent_to(1, steps.nether));
        assert_eq!(
            boundary.drain_at_outer_boundary(&mut steps),
            [TransferOutcome::Completed { root: actor(1) }]
        );
        assert_eq!(boundary.next_len(), 1);
        assert_eq!(
            boundary.drain_at_outer_boundary(&mut steps),
            [TransferOutcome::Completed { root: actor(2) }]
        );
        assert!(boundary.is_empty());
    }

    #[test]
    fn an_intent_queued_for_the_next_drain_runs_before_one_raised_for_this_drain() {
        let mut steps = Steps::new();
        let ow = steps.overworld;
        steps.spawn_in(
            ow,
            4,
            vt::ZOMBIE,
            uuid_of(4),
            default_pose(),
            JavaHashSet::default(),
        );
        steps.spawn_in(
            ow,
            5,
            vt::ZOMBIE,
            uuid_of(5),
            default_pose(),
            JavaHashSet::default(),
        );
        let mut boundary = TransferBoundary::default();
        boundary.raise_for_next_drain(intent_to(5, steps.nether));
        boundary.raise(intent_to(4, steps.nether));
        assert_eq!((boundary.current_len(), boundary.next_len()), (1, 1));
        let roots: Vec<ActorRef> = boundary
            .drain_at_outer_boundary(&mut steps)
            .into_iter()
            .map(|outcome| match outcome {
                TransferOutcome::Completed { root } => root,
                other => panic!("every transfer completes, got {other:?}"),
            })
            .collect();
        assert_eq!(roots, [actor(5), actor(4)]);
        assert!(boundary.is_empty());
    }

    #[test]
    fn a_pending_intent_is_replaced_by_a_later_one_for_the_same_root() {
        let mut steps = Steps::new();
        let ow = steps.overworld;
        steps.spawn_in(
            ow,
            4,
            vt::ZOMBIE,
            uuid_of(4),
            default_pose(),
            JavaHashSet::default(),
        );
        let end = steps.open_level(LevelKey::END);
        let mut boundary = TransferBoundary::default();
        boundary.raise(intent_to(4, steps.nether));
        boundary.raise(intent_to(4, end));
        assert_eq!(boundary.len(), 1);
        assert_eq!(
            boundary.drain_at_outer_boundary(&mut steps),
            [TransferOutcome::Completed { root: actor(4) }]
        );
        assert_eq!(steps.staged_to, [end]);
    }

    #[test]
    fn the_staged_pins_hold_both_levels_open_through_publish_until_released() {
        let mut steps = Steps::new();
        let ow = steps.overworld;
        let nether = steps.nether;
        steps.spawn_in(
            ow,
            1,
            vt::ZOMBIE,
            uuid_of(1),
            default_pose(),
            JavaHashSet::default(),
        );
        steps.drain_store_queues();
        steps.close_probe = Some(nether.instance);
        assert_eq!(
            steps.run(actor(1)),
            [TransferOutcome::Completed { root: actor(1) }]
        );
        assert_eq!(
            steps.close_result,
            Some(Err(CloseRefused::Busy { pins: 1 }))
        );
        assert_pins_held_through_all_publish_hooks(&steps.completed[0]);
        assert!(
            steps
                .store_mut(ow.instance)
                .notices_mut()
                .drain_released()
                .next()
                .is_none()
        );
        assert!(
            steps
                .store_mut(nether.instance)
                .notices_mut()
                .drain_released()
                .next()
                .is_none()
        );
        assert!(
            steps
                .store_mut(ow.instance)
                .departures_mut()
                .drain_released()
                .next()
                .is_none()
        );
        assert_eq!(steps.lives.close(ow.instance), Ok(ow));
        assert_eq!(steps.lives.close(nether.instance), Ok(nether));
    }

    #[test]
    fn a_reopened_level_of_the_same_name_never_receives_a_transfer_queued_for_the_closed_one() {
        let mut steps = Steps::new();
        let ow = steps.overworld;
        let closed = steps.nether;
        steps.spawn_in(
            ow,
            1,
            vt::ZOMBIE,
            uuid_of(1),
            default_pose(),
            JavaHashSet::default(),
        );
        let mut boundary = TransferBoundary::default();
        boundary.raise(intent_to(1, closed));
        assert_eq!(steps.lives.close(closed.instance), Ok(closed));
        steps.directory.retire_level(closed.instance);
        let reopened = steps.open_level(LevelKey::NETHER);
        assert_eq!(reopened.key, closed.key);
        assert_ne!(reopened.instance, closed.instance);
        assert!(matches!(steps.lives.pin(closed), Err(PinMiss::Retired)));
        let renamed = LevelLifetime {
            key: LevelKey::END,
            instance: reopened.instance,
        };
        assert!(matches!(
            steps.lives.pin(renamed),
            Err(PinMiss::KeyMismatch { open }) if open == LevelKey::NETHER
        ));
        assert_eq!(
            boundary.drain_at_outer_boundary(&mut steps),
            [TransferOutcome::Dropped { root: actor(1) }]
        );
        assert_eq!(steps.pin_misses, [PinMiss::Retired]);
        assert_eq!(steps.events, [Event::Stage(actor(1))]);
        assert!(steps.completed.is_empty());
        assert_eq!(steps.lives.pins(reopened.instance), Some(0));
        boundary.raise(intent_to(1, reopened));
        assert_eq!(
            boundary.drain_at_outer_boundary(&mut steps),
            [TransferOutcome::Completed { root: actor(1) }]
        );
        assert_eq!(steps.completed[0].to, reopened);
        assert_eq!(steps.staged_to, [closed, reopened]);
    }

    #[test]
    fn the_commit_operand_refuses_a_plan_pinned_to_another_instance_of_the_lent_level() {
        let mut steps = Steps::new();
        let (overworld, nether) = (steps.overworld, steps.nether);
        let occ_root = steps.spawn_in(
            overworld,
            1,
            vt::ZOMBIE,
            uuid_of(1),
            default_pose(),
            JavaHashSet::default(),
        );
        let second_nether = steps.open_level(LevelKey::NETHER);
        let plan = TransferPlan::new(
            steps.lives.pin(overworld).unwrap(),
            steps.lives.pin(nether).unwrap(),
            vec![PlanNode {
                actor: actor(1),
                occupant: occ_root,
                parent: None,
                expected_seat: None,
                transition: at(),
                kind: NodeKind::Entity,
            }],
        );
        let refused = {
            let (src, dst) = store_pair_mut(
                &mut steps.stores,
                overworld.instance,
                second_nether.instance,
            )
            .unwrap();
            let mut operand = TransferCommitOperand::new(
                src,
                dst,
                &mut steps.directory,
                &steps.lives,
                &mut steps.transit,
                &mut steps.next_id,
            );
            let mut ledger = TransferPublicationLedger::default();
            let res = admit_and_commit(&mut operand, plan, &mut ledger);
            assert!(ledger.is_empty());
            res
        };
        let Err((plan, why)) = refused else {
            panic!("an operand lent another nether instance must refuse the plan");
        };
        assert_eq!(why, TransferRefusal::LevelRetired);
        assert!(steps.store(second_nether.instance).is_empty());
        assert_eq!(steps.lives.pins(nether.instance), Some(1));
        drop(plan);
        assert_eq!(steps.lives.pins(nether.instance), Some(0));
        assert_eq!(steps.lives.pins(second_nether.instance), Some(0));
    }

    #[test]
    fn an_excluded_node_takes_its_subtree_and_keeps_its_first_reason() {
        let mut lives = LevelLives::default();
        let ow = lives.open(LevelKey::OVERWORLD);
        let nether = lives.open(LevelKey::NETHER);
        let tr = at();
        let node = |raw: u32, parent: Option<u16>| PlanNode {
            actor: actor(raw),
            occupant: ent(raw),
            parent,
            expected_seat: parent.map(|p| (ent(u32::from(p) + 1), 0)),
            transition: tr,
            kind: NodeKind::Entity,
        };
        let mut plan = TransferPlan::new(
            lives.pin(ow).unwrap(),
            lives.pin(nether).unwrap(),
            vec![node(1, None), node(2, Some(0)), node(3, Some(1))],
        );
        plan.exclude(1, TransferRefusal::Vetoed);
        plan.exclude(2, TransferRefusal::Canceled);
        assert_eq!(plan.excluded, [(1, TransferRefusal::Vetoed)]);
        assert!(plan.is_included(0) && !plan.is_included(1) && !plan.is_included(2));
        assert_eq!(plan.root_refusal(), None);
        assert_eq!(
            plan.included().map(|(index, _)| index).collect::<Vec<_>>(),
            [0]
        );
        plan.exclude(0, TransferRefusal::StaleRoot);
        assert_eq!(plan.root_refusal(), Some(TransferRefusal::StaleRoot));
        assert_eq!(plan.included().count(), 0);
    }

    #[test]
    fn a_mixed_tree_transfers_boat_player_zombie_and_chicken_with_fresh_tags_and_held_pins() {
        let mut steps = Steps::new();
        let ow = steps.overworld;
        let nether = steps.nether;
        let boat = steps.spawn_in(
            ow,
            1,
            vt::OAK_BOAT,
            uuid_of(1),
            default_pose(),
            grown_a_and_p(),
        );
        let zombie = steps.spawn_in(
            ow,
            2,
            vt::ZOMBIE,
            uuid_of(2),
            default_pose(),
            grown_a_and_p(),
        );
        let chicken = steps.spawn_in(
            ow,
            3,
            vt::CHICKEN,
            uuid_of(3),
            default_pose(),
            JavaHashSet::default(),
        );
        let old_pb = body(0, 1);
        let player_conn = ConnIncarnation::from_u64(77).unwrap();
        let rider_player = steps.spawn_player_with_conn_in(
            ow,
            old_pb,
            uuid_of(4),
            player_conn,
            default_pose(),
            grown_a_and_p(),
        );
        steps.seat_in(ow, zombie, boat);
        steps.seat_in(ow, rider_player, boat);
        steps.seat_in(ow, chicken, zombie);
        assert_eq!(
            steps.store(ow.instance).riding().passengers_of(boat),
            [rider_player, zombie]
        );
        assert_eq!(
            steps.store(ow.instance).riding().passengers_of(zombie),
            [chicken]
        );
        assert_eq!(
            steps.transit.homes.home(old_pb.key),
            Some(PlayerRecordHome {
                level: ow.instance,
                body: old_pb,
                uuid: uuid_of(4),
                conn: player_conn,
            })
        );
        steps.drain_store_queues();

        assert_eq!(
            steps.run(actor(1)),
            [TransferOutcome::Completed { root: actor(1) }]
        );
        let done = &steps.completed[0];
        assert_eq!(done.included, [1, 3, 2, 0]);
        assert!(done.excluded.is_empty());
        assert_eq!(
            done.commit_order
                .iter()
                .map(|step| step.plan_index)
                .collect::<Vec<_>>(),
            [1, 3, 2, 0]
        );
        assert_pins_held_through_all_publish_hooks(done);
        assert_eq!(steps.lives.pins(ow.instance), Some(0));
        assert_eq!(steps.lives.pins(nether.instance), Some(0));

        assert!(steps.store(ow.instance).is_empty());
        assert!(steps.store(ow.instance).player_body(old_pb).is_none());
        for old_id in [1, 2, 3] {
            let id = EntityId::new(old_id).unwrap();
            assert_ne!(steps.directory.route(id), Some(ow.instance));
            assert!(
                steps
                    .store(ow.instance)
                    .resolve_in(ow.instance, id)
                    .is_none()
            );
        }

        let [dest_boat, dest_player, dest_zombie, dest_chicken] = [
            done.dest_occupants[done.slot(0)],
            done.dest_occupants[done.slot(1)],
            done.dest_occupants[done.slot(2)],
            done.dest_occupants[done.slot(3)],
        ];
        let dest_pb = dest_player.player().expect("dest player body");
        assert_eq!(dest_pb.key, old_pb.key);
        assert_eq!(dest_pb.guard, old_pb.guard.next().unwrap());
        assert_eq!(
            steps.transit.homes.home(old_pb.key),
            Some(PlayerRecordHome {
                level: nether.instance,
                body: dest_pb,
                uuid: uuid_of(4),
                conn: player_conn,
            })
        );
        assert_eq!(done.transit_outbox.len(), 1);
        assert_eq!(done.transit_outbox[0].conn, player_conn);
        assert_eq!(done.transit_outbox[0].source_body, old_pb);
        assert_eq!(done.transit_outbox[0].dest_body, dest_pb);
        assert!(matches!(
            done.transit_outbox[0].packets.as_slice(),
            [TransitPacket::RespawnDimension { from, to, dest_body, .. }]
                if *from == ow && *to == nether && *dest_body == dest_pb
        ));
        let departed_ids: Vec<EntityId> = done
            .departures
            .iter()
            .map(|dep| match *dep {
                DepartureEvent::Transferred(rec) => rec.id,
                DepartureEvent::Removed(rec) => panic!("unexpected removal {rec:?}"),
            })
            .collect();
        assert_eq!(
            departed_ids,
            [
                EntityId::new(3).unwrap(),
                EntityId::new(2).unwrap(),
                EntityId::new(1).unwrap()
            ]
        );
        let dest_joined: Vec<ServerOccupant> = done
            .dest_notices
            .iter()
            .filter_map(|n| match *n {
                Notice::Joined { at, .. } => Some(at),
                _ => None,
            })
            .collect();
        assert_eq!(dest_joined, [dest_chicken, dest_zombie, dest_boat]);
        let src_left: Vec<EntityId> = done
            .source_notices
            .iter()
            .filter_map(|n| match *n {
                Notice::Left {
                    id,
                    reason: RemovalReason::ChangedDimension,
                    ..
                } => Some(id),
                _ => None,
            })
            .collect();
        assert_eq!(
            src_left,
            [
                EntityId::new(3).unwrap(),
                EntityId::new(2).unwrap(),
                EntityId::new(1).unwrap()
            ]
        );
        let dest_rides: Vec<(ServerOccupant, Option<ServerOccupant>)> = done
            .dest_notices
            .iter()
            .filter_map(|n| match *n {
                Notice::Rode { rider, vehicle } => Some((rider, vehicle)),
                _ => None,
            })
            .collect();
        assert_eq!(
            dest_rides,
            [
                (dest_chicken, Some(dest_zombie)),
                (dest_player, Some(dest_boat)),
                (dest_zombie, Some(dest_boat)),
            ]
        );
        let dest = steps.store(nether.instance);
        assert_eq!(dest.len(), 3);
        assert_eq!(
            dest.riding().passengers_of(dest_boat),
            [dest_player, dest_zombie]
        );
        assert_eq!(dest.riding().passengers_of(dest_zombie), [dest_chicken]);
        assert_eq!(dest.riding().root_of(dest_chicken), dest_boat);
        for &(occ_ent, raw_uuid) in &[
            (dest_boat, uuid_of(1)),
            (dest_zombie, uuid_of(2)),
            (dest_chicken, uuid_of(3)),
        ] {
            assert_eq!(dest.by_uuid(raw_uuid), Some(occ_ent));
        }
        for plan_index in [0, 2, 3] {
            let opt_id = done.dest_ids[done.slot(plan_index)];
            let id = opt_id.unwrap();
            assert_eq!(steps.directory.route(id), Some(nether.instance));
            assert!(dest.resolve_in(nether.instance, id).is_some());
        }
        assert_eq!(
            order(dest.cold(dest_boat.entity_key().unwrap()).unwrap().tags()),
            ["p", "a"]
        );
        assert_eq!(
            order(dest.cold(dest_zombie.entity_key().unwrap()).unwrap().tags()),
            ["p", "a"]
        );
        assert_eq!(
            order(
                dest.player_body(dest_player.player().unwrap())
                    .unwrap()
                    .cold()
                    .tags()
            ),
            ["p", "a"]
        );
        assert!(
            steps
                .store_mut(ow.instance)
                .notices_mut()
                .drain_released()
                .next()
                .is_none()
        );
        assert!(
            steps
                .store_mut(nether.instance)
                .notices_mut()
                .drain_released()
                .next()
                .is_none()
        );
        assert!(
            steps
                .store_mut(ow.instance)
                .departures_mut()
                .drain_released()
                .next()
                .is_none()
        );
        assert!(
            steps
                .store_mut(nether.instance)
                .departures_mut()
                .drain_released()
                .next()
                .is_none()
        );
        assert_eq!(steps.lives.close(ow.instance), Ok(ow));
        assert_eq!(steps.lives.close(nether.instance), Ok(nether));
    }

    #[test]
    fn a_veto_mutating_source_riding_graph_or_replacing_player_body_is_caught_by_admission() {
        let mut dismount_case = Steps::new();
        let ow = dismount_case.overworld;
        let nether = dismount_case.nether;
        let boat = dismount_case.spawn_in(
            ow,
            1,
            vt::OAK_BOAT,
            uuid_of(1),
            default_pose(),
            JavaHashSet::default(),
        );
        let zombie = dismount_case.spawn_in(
            ow,
            2,
            vt::ZOMBIE,
            uuid_of(2),
            default_pose(),
            JavaHashSet::default(),
        );
        let chicken = dismount_case.spawn_in(
            ow,
            3,
            vt::CHICKEN,
            uuid_of(3),
            default_pose(),
            JavaHashSet::default(),
        );
        let pb = body(0, 1);
        let rider_player = dismount_case.spawn_player_in(
            ow,
            pb,
            uuid_of(4),
            default_pose(),
            JavaHashSet::default(),
        );
        dismount_case.seat_in(ow, zombie, boat);
        dismount_case.seat_in(ow, rider_player, boat);
        dismount_case.seat_in(ow, chicken, zombie);
        dismount_case.veto_action = VetoAction::Dismount(zombie);
        assert_eq!(
            dismount_case.run(actor(1)),
            [TransferOutcome::Completed { root: actor(1) }]
        );
        let done = &dismount_case.completed[0];
        assert_eq!(done.included, [1, 0]);
        assert_eq!(done.excluded, [(2, TransferRefusal::Canceled)]);
        let dest = dismount_case.store(nether.instance);
        assert_eq!(
            dest.riding()
                .passengers_of(done.dest_occupants[done.slot(0)]),
            [done.dest_occupants[done.slot(1)]]
        );
        let src = dismount_case.store(ow.instance);
        assert_eq!(src.len(), 2);
        assert_eq!(src.riding().passengers_of(zombie), [chicken]);

        let mut replace_case = Steps::new();
        let ow = replace_case.overworld;
        let nether = replace_case.nether;
        let boat = replace_case.spawn_in(
            ow,
            1,
            vt::OAK_BOAT,
            uuid_of(1),
            default_pose(),
            JavaHashSet::default(),
        );
        let zombie = replace_case.spawn_in(
            ow,
            2,
            vt::ZOMBIE,
            uuid_of(2),
            default_pose(),
            JavaHashSet::default(),
        );
        let chicken = replace_case.spawn_in(
            ow,
            3,
            vt::CHICKEN,
            uuid_of(3),
            default_pose(),
            JavaHashSet::default(),
        );
        let old_pb = body(0, 1);
        let new_pb = body(0, 2);
        let rider_player = replace_case.spawn_player_in(
            ow,
            old_pb,
            uuid_of(4),
            default_pose(),
            JavaHashSet::default(),
        );
        replace_case.seat_in(ow, zombie, boat);
        replace_case.seat_in(ow, rider_player, boat);
        replace_case.seat_in(ow, chicken, zombie);
        replace_case.veto_action = VetoAction::ReplacePlayerBody {
            old: old_pb,
            replacement: new_pb,
            vehicle: boat,
        };
        assert_eq!(
            replace_case.run(actor(1)),
            [TransferOutcome::Completed { root: actor(1) }]
        );
        let done = &replace_case.completed[0];
        assert_eq!(done.included, [3, 2, 0]);
        assert_eq!(done.excluded, [(1, TransferRefusal::Canceled)]);
        let dest = replace_case.store(nether.instance);
        assert_eq!(
            dest.riding()
                .passengers_of(done.dest_occupants[done.slot(0)]),
            [done.dest_occupants[done.slot(2)]]
        );
        assert_eq!(
            dest.riding()
                .passengers_of(done.dest_occupants[done.slot(2)]),
            [done.dest_occupants[done.slot(3)]]
        );
        let src = replace_case.store(ow.instance);
        assert!(src.player_body(new_pb).is_some());
        assert_eq!(
            src.riding().vehicle_of(ServerOccupant::Player(new_pb)),
            None
        );
    }

    #[test]
    fn a_post_veto_revoked_or_mismatched_player_transit_ticket_refuses_cleanly_at_admission() {
        let mut revoked = Steps::new();
        let ow = revoked.overworld;
        let pb = body(0, 1);
        revoked.spawn_player_in(ow, pb, uuid_of(1), default_pose(), grown_a_and_p());
        revoked.veto_action = VetoAction::RevokePlayerTransit;
        assert_eq!(
            revoked.run(ActorRef::Player(pb)),
            [TransferOutcome::Refused {
                root: ActorRef::Player(pb),
                why: TransferRefusal::TransitRefused,
            }]
        );
        assert!(revoked.store(ow.instance).player_body(pb).is_some());
        assert!(revoked.store(revoked.nether.instance).is_empty());
        assert_eq!(
            revoked
                .transit
                .homes
                .home(pb.key)
                .map(|h| (h.level, h.body)),
            Some((ow.instance, pb))
        );
        assert_eq!(revoked.lives.pins(ow.instance), Some(0));

        let mut mismatched_level = Steps::new();
        let ow = mismatched_level.overworld;
        let pb = body(0, 1);
        let wrong_dest = body(0, 2);
        let conn_a = ConnIncarnation::from_u64(55).unwrap();
        mismatched_level.spawn_player_with_conn_in(
            ow,
            pb,
            uuid_of(2),
            conn_a,
            default_pose(),
            JavaHashSet::default(),
        );
        mismatched_level.transit.override_ticket = Some(PlayerTransitTicket {
            source_body: pb,
            dest_body: wrong_dest,
            uuid: uuid_of(2),
            from: ow.instance,
            to: ow.instance,
            conn: conn_a,
            packets: Vec::new(),
        });
        assert_eq!(
            mismatched_level.run(ActorRef::Player(pb)),
            [TransferOutcome::Refused {
                root: ActorRef::Player(pb),
                why: TransferRefusal::TransitRefused,
            }]
        );
        assert!(
            mismatched_level
                .store(ow.instance)
                .player_body(pb)
                .is_some()
        );
        assert!(
            mismatched_level
                .store(mismatched_level.nether.instance)
                .player_body(wrong_dest)
                .is_none()
        );
        assert_eq!(
            mismatched_level
                .transit
                .homes
                .home(pb.key)
                .map(|h| (h.level, h.body)),
            Some((ow.instance, pb))
        );

        let mut mismatched_key = Steps::new();
        let ow = mismatched_key.overworld;
        let nether = mismatched_key.nether;
        let pb = body(0, 1);
        let other_key_dest = body(1, 2);
        assert_ne!(other_key_dest.key, pb.key);
        let conn_b = ConnIncarnation::from_u64(88).unwrap();
        mismatched_key.spawn_player_with_conn_in(
            ow,
            pb,
            uuid_of(3),
            conn_b,
            default_pose(),
            JavaHashSet::default(),
        );
        mismatched_key.transit.override_ticket = Some(PlayerTransitTicket {
            source_body: pb,
            dest_body: other_key_dest,
            uuid: uuid_of(3),
            from: ow.instance,
            to: nether.instance,
            conn: conn_b,
            packets: Vec::new(),
        });
        assert_eq!(
            mismatched_key.run(ActorRef::Player(pb)),
            [TransferOutcome::Refused {
                root: ActorRef::Player(pb),
                why: TransferRefusal::TransitRefused,
            }]
        );
        assert!(mismatched_key.store(ow.instance).player_body(pb).is_some());
        assert!(
            mismatched_key
                .store(nether.instance)
                .player_body(other_key_dest)
                .is_none()
        );
        assert_eq!(
            mismatched_key
                .transit
                .homes
                .home(pb.key)
                .map(|h| (h.level, h.body)),
            Some((ow.instance, pb))
        );
        assert_eq!(mismatched_key.transit.homes.home(other_key_dest.key), None);
        assert_eq!(mismatched_key.lives.pins(ow.instance), Some(0));
        assert_eq!(mismatched_key.lives.pins(nether.instance), Some(0));

        let mut wrong_home = Steps::new();
        let ow = wrong_home.overworld;
        let nether = wrong_home.nether;
        let pb = body(0, 1);
        wrong_home.spawn_player_in(ow, pb, uuid_of(4), default_pose(), JavaHashSet::default());
        wrong_home
            .transit
            .homes
            .replace_body(pb.key, nether.instance, pb);
        assert_eq!(
            wrong_home.run(ActorRef::Player(pb)),
            [TransferOutcome::Refused {
                root: ActorRef::Player(pb),
                why: TransferRefusal::TransitRefused,
            }]
        );
        assert!(wrong_home.store(ow.instance).player_body(pb).is_some());
        assert!(wrong_home.store(nether.instance).is_empty());
        assert_eq!(
            wrong_home
                .transit
                .homes
                .home(pb.key)
                .map(|h| (h.level, h.body)),
            Some((nether.instance, pb))
        );
    }

    #[test]
    fn a_transfer_preserves_preexisting_store_notices_and_settles_concrete_player_record_homes_directly()
     {
        let mut lives = LevelLives::default();
        let ow = lives.open(LevelKey::OVERWORLD);
        let nether = lives.open(LevelKey::NETHER);
        let mut dir = ServerDirectory::default();
        let mut src = Store::new(ow);
        let mut dst = Store::new(nether);
        let mut homes = PlayerRecordHomes::default();
        let mut next_id = 900u32;

        let boat_base = EntityBase::new(
            EntityId::new(10).unwrap(),
            vt::OAK_BOAT,
            sunrise_sim::store::base::u128_to_uuid(uuid_of(10)),
            default_pose().position,
            DEFAULT_MAX_AIR,
        );
        let boat_bounds = Aabb::new(
            default_pose().position,
            default_pose().position.add_vector(Vec3::new(1.0, 1.0, 1.0)),
        );
        let boat_occ = {
            let pin = lives.pin(ow).unwrap();
            let mut edit = src.edit_server(&mut dir, pin);
            let key = edit
                .spawn(boat_base, ColdBase::new(), boat_bounds, false)
                .expect("boat spawn");
            edit.commit().expect("commit");
            ServerOccupant::Entity(key)
        };
        let bystander_base = EntityBase::new(
            EntityId::new(20).unwrap(),
            vt::ZOMBIE,
            sunrise_sim::store::base::u128_to_uuid(uuid_of(20)),
            default_pose().position,
            DEFAULT_MAX_AIR,
        );
        {
            let pin = lives.pin(nether).unwrap();
            let mut edit = dst.edit_server(&mut dir, pin);
            edit.spawn(bystander_base, ColdBase::new(), boat_bounds, false)
                .expect("bystander spawn");
            edit.commit().expect("commit");
        }
        let old_pb = body(7, 1);
        let conn = ConnIncarnation::from_u64(303).unwrap();
        {
            let pin = lives.pin(ow).unwrap();
            let mut edit = src.edit_server(&mut dir, pin);
            edit.register_player_body(
                old_pb,
                PlayerSyncedBody::with_health(20.0).with_pose(
                    default_pose().position,
                    default_pose().rotation[0],
                    default_pose().rotation[1],
                ),
            )
            .expect("register player");
            edit.start_riding(
                ServerOccupant::Player(old_pb),
                boat_occ,
                false,
                &rules(Side::Server),
            )
            .expect("seat player");
            edit.commit().expect("commit");
        }
        homes.register(PlayerRecordHome {
            level: ow.instance,
            body: old_pb,
            uuid: uuid_of(40),
            conn,
        });

        let src_pre_notices = src.notices().released().to_vec();
        let dst_pre_notices = dst.notices().released().to_vec();
        assert_eq!(src_pre_notices.len(), 2);
        assert_eq!(dst_pre_notices.len(), 1);

        let plan = TransferPlan::stage_tree(
            lives.pin(ow).unwrap(),
            lives.pin(nether).unwrap(),
            &src,
            actor(10),
            boat_occ,
            at(),
        )
        .expect("stage tree");
        let mut ledger = TransferPublicationLedger::default();
        {
            let mut operand = TransferCommitOperand::new(
                &mut src,
                &mut dst,
                &mut dir,
                &lives,
                &mut homes,
                &mut next_id,
            );
            admit_and_commit(&mut operand, plan, &mut ledger)
                .unwrap_or_else(|(_, why)| panic!("admit and commit refused: {why:?}"));
        }

        struct DirectSink<'a> {
            lives: &'a mut LevelLives,
            from: LevelInstance,
            to: LevelInstance,
            phases: Vec<PublishPhase>,
            close_probes: Vec<CloseProbe>,
            packets: Vec<StagedTransitPackets>,
            source_notices: Vec<Notice<ServerOccupant>>,
            dest_notices: Vec<Notice<ServerOccupant>>,
            departures: Vec<DepartureEvent>,
            dest_occupants: Vec<ServerOccupant>,
        }

        impl DirectSink<'_> {
            fn probe(&mut self, phase: PublishPhase) {
                if self.phases.last() != Some(&phase) {
                    self.phases.push(phase);
                    let f = self.lives.close(self.from);
                    let t = self.lives.close(self.to);
                    self.close_probes.push((phase, f, t));
                }
            }
        }

        impl TransferPublisher for DirectSink<'_> {
            fn deliver_transit_packets(&mut self, packets: &[StagedTransitPackets]) {
                self.probe(PublishPhase::TransitPackets);
                self.packets.extend_from_slice(packets);
            }

            fn deliver_notices(
                &mut self,
                source: &[Notice<ServerOccupant>],
                dest: &[Notice<ServerOccupant>],
            ) {
                self.probe(PublishPhase::Notices);
                self.source_notices.extend_from_slice(source);
                self.dest_notices.extend_from_slice(dest);
            }

            fn deliver_departures(&mut self, departures: &[DepartureEvent]) {
                self.probe(PublishPhase::Departures);
                self.departures.extend_from_slice(departures);
            }

            fn post_teleport(&mut self, committed: &[CommittedNode]) {
                self.probe(PublishPhase::PostTeleport);
                self.dest_occupants
                    .extend(committed.iter().map(|n| n.dest_occupant));
            }
        }

        let mut sink = DirectSink {
            lives: &mut lives,
            from: ow.instance,
            to: nether.instance,
            phases: Vec::new(),
            close_probes: Vec::new(),
            packets: Vec::new(),
            source_notices: Vec::new(),
            dest_notices: Vec::new(),
            departures: Vec::new(),
            dest_occupants: Vec::new(),
        };
        ledger.publish_all(&mut sink);
        assert!(ledger.is_empty());
        let DirectSink {
            phases,
            close_probes,
            packets,
            source_notices,
            dest_notices,
            departures,
            dest_occupants,
            ..
        } = sink;

        assert_eq!(
            phases,
            [
                PublishPhase::TransitPackets,
                PublishPhase::Notices,
                PublishPhase::Departures,
                PublishPhase::PostTeleport,
            ]
        );
        for (_, from_close, to_close) in &close_probes {
            assert_eq!(*from_close, Err(CloseRefused::Busy { pins: 1 }));
            assert_eq!(*to_close, Err(CloseRefused::Busy { pins: 1 }));
        }
        assert_eq!(lives.close(ow.instance), Ok(ow));
        assert_eq!(lives.close(nether.instance), Ok(nether));

        assert!(dest_occupants[1].entity_key().is_some());
        let dest_pb = dest_occupants[0].player().expect("dest player");
        assert_eq!(dest_pb.key, old_pb.key);
        assert_eq!(dest_pb.guard, old_pb.guard.next().unwrap());
        assert_eq!(
            homes.home(old_pb.key),
            Some(PlayerRecordHome {
                level: nether.instance,
                body: dest_pb,
                uuid: uuid_of(40),
                conn,
            })
        );
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].conn, conn);
        assert_eq!(packets[0].dest_body, dest_pb);
        assert_eq!(departures.len(), 1);
        assert!(matches!(
            departures[0],
            DepartureEvent::Transferred(rec) if rec.id == EntityId::new(10).unwrap()
        ));
        assert!(source_notices.iter().any(|n| matches!(
            n,
            Notice::Left {
                reason: RemovalReason::ChangedDimension,
                ..
            }
        )));
        assert!(
            dest_notices
                .iter()
                .any(|n| matches!(n, Notice::Joined { .. }))
        );
        assert_eq!(
            src.notices_mut().drain_released().collect::<Vec<_>>(),
            src_pre_notices
        );
        assert_eq!(
            dst.notices_mut().drain_released().collect::<Vec<_>>(),
            dst_pre_notices
        );
        assert!(src.departures_mut().drain_released().next().is_none());
        assert!(dst.departures_mut().drain_released().next().is_none());
    }

    #[test]
    fn a_commit_unwind_rolls_back_player_record_home_outbox_and_both_stores_together() {
        let mut lives = LevelLives::default();
        let ow = lives.open(LevelKey::OVERWORLD);
        let nether = lives.open(LevelKey::NETHER);
        let mut dir = ServerDirectory::default();
        let mut src = Store::new(ow);
        let mut dst = Store::new(nether);
        let mut next_id = 300;

        let pb_a = body(11, 1);
        let pb_b = body(12, 1);
        let home_a = PlayerRecordHome {
            level: ow.instance,
            body: pb_a,
            uuid: uuid_of(41),
            conn: ConnIncarnation::from_u64(311).unwrap(),
        };
        let home_b = PlayerRecordHome {
            level: ow.instance,
            body: pb_b,
            uuid: uuid_of(42),
            conn: ConnIncarnation::from_u64(312).unwrap(),
        };

        let boat_bounds = Aabb::new(
            default_pose().position,
            default_pose().position.add_vector(Vec3::new(1.0, 1.0, 1.0)),
        );
        let boat = {
            let mut edit = src.edit_server(&mut dir, lives.pin(ow).unwrap());
            let b = edit
                .spawn(
                    EntityBase::new(
                        EntityId::new(20).unwrap(),
                        vt::OAK_BOAT,
                        sunrise_sim::store::base::u128_to_uuid(uuid_of(20)),
                        default_pose().position,
                        DEFAULT_MAX_AIR,
                    ),
                    ColdBase::new(),
                    boat_bounds,
                    true,
                )
                .unwrap();
            edit.register_player_body(pb_a, PlayerSyncedBody::with_health(20.0))
                .unwrap();
            edit.register_player_body(pb_b, PlayerSyncedBody::with_health(18.0))
                .unwrap();
            edit.start_riding(
                ServerOccupant::Player(pb_a),
                ServerOccupant::Entity(b),
                true,
                &rules(Side::Server),
            )
            .unwrap();
            edit.start_riding(
                ServerOccupant::Player(pb_b),
                ServerOccupant::Entity(b),
                true,
                &rules(Side::Server),
            )
            .unwrap();
            edit.commit();
            b
        };

        struct FaultingSecondSettle {
            homes: PlayerRecordHomes,
            settled: usize,
        }

        impl PlayerRecordTransit for FaultingSecondSettle {
            fn record_home(&self, key: PlayerKey) -> Option<PlayerRecordHome> {
                self.homes.record_home(key)
            }

            fn admit_player_transit(
                &mut self,
                source_body: PlayerBody,
                from: LevelLifetime,
                to: LevelLifetime,
                dest_pose: Pose,
            ) -> Option<PlayerTransitTicket> {
                self.homes
                    .admit_player_transit(source_body, from, to, dest_pose)
            }

            fn settle_player_transit(&mut self, ticket: PlayerTransitTicket) {
                self.settled += 1;
                self.homes.settle_player_transit(ticket);
                if self.settled == 2 {
                    panic!("simulated mid-commit fault after second player home mutated");
                }
            }

            fn rollback_player_transit(&mut self, undo: PlayerTransitUndo) {
                self.homes.rollback_player_transit(undo);
            }
        }

        let mut transit = FaultingSecondSettle {
            homes: PlayerRecordHomes::default(),
            settled: 0,
        };
        transit.homes.register(home_a);
        transit.homes.register(home_b);

        let plan = TransferPlan::stage_tree(
            lives.pin(ow).unwrap(),
            lives.pin(nether).unwrap(),
            &src,
            actor(20),
            ServerOccupant::Entity(boat),
            at(),
        )
        .expect("stage boat + two players");

        let mut ledger = TransferPublicationLedger::default();
        let panic_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut operand = TransferCommitOperand::new(
                &mut src,
                &mut dst,
                &mut dir,
                &lives,
                &mut transit,
                &mut next_id,
            );
            let _ = admit_and_commit(&mut operand, plan, &mut ledger);
        }));
        assert!(panic_res.is_err());

        assert!(ledger.is_empty());
        assert_eq!(transit.homes.home(pb_a.key), Some(home_a));
        assert_eq!(transit.homes.home(pb_b.key), Some(home_b));
        assert_eq!(src.len(), 1);
        assert_eq!(dst.len(), 0);
        assert!(src.player_body(pb_a).is_some());
        assert!(src.player_body(pb_b).is_some());
        assert_eq!(
            src.riding().passengers_of(ServerOccupant::Entity(boat)),
            [ServerOccupant::Player(pb_a), ServerOccupant::Player(pb_b)]
        );
        assert_eq!(dir.route(EntityId::new(20).unwrap()), Some(ow.instance));
        assert_eq!(dir.len(), 1);
    }

    #[test]
    fn a_publish_unwind_preserves_owed_departures_under_exact_lifetime_and_resumes_without_duplicates()
     {
        let mut lives = LevelLives::default();
        let ow = lives.open(LevelKey::OVERWORLD);
        let other_ow = lives.open(LevelKey::OVERWORLD);
        let nether = lives.open(LevelKey::NETHER);
        let mut dir = ServerDirectory::default();
        let mut src = Store::new(ow);
        let mut dst = Store::new(nether);
        let mut homes = PlayerRecordHomes::default();
        let mut next_id = 400;

        let old_pb = body(21, 1);
        let conn = ConnIncarnation::from_u64(321).unwrap();
        homes.register(PlayerRecordHome {
            level: ow.instance,
            body: old_pb,
            uuid: uuid_of(51),
            conn,
        });

        let boat_bounds = Aabb::new(
            default_pose().position,
            default_pose().position.add_vector(Vec3::new(1.0, 1.0, 1.0)),
        );
        let boat = {
            let mut edit = src.edit_server(&mut dir, lives.pin(ow).unwrap());
            let b = edit
                .spawn(
                    EntityBase::new(
                        EntityId::new(30).unwrap(),
                        vt::OAK_BOAT,
                        sunrise_sim::store::base::u128_to_uuid(uuid_of(30)),
                        default_pose().position,
                        DEFAULT_MAX_AIR,
                    ),
                    ColdBase::new(),
                    boat_bounds,
                    true,
                )
                .unwrap();
            edit.register_player_body(old_pb, PlayerSyncedBody::with_health(20.0))
                .unwrap();
            edit.start_riding(
                ServerOccupant::Player(old_pb),
                ServerOccupant::Entity(b),
                true,
                &rules(Side::Server),
            )
            .unwrap();
            edit.commit();
            b
        };
        src.notices_mut().drain_released().for_each(drop);
        src.departures_mut().drain_released().for_each(drop);

        let mut ledger = TransferPublicationLedger::default();
        {
            let plan = TransferPlan::stage_tree(
                lives.pin(ow).unwrap(),
                lives.pin(nether).unwrap(),
                &src,
                actor(30),
                ServerOccupant::Entity(boat),
                at(),
            )
            .expect("stage boat + player");
            let mut operand = TransferCommitOperand::new(
                &mut src,
                &mut dst,
                &mut dir,
                &lives,
                &mut homes,
                &mut next_id,
            );
            admit_and_commit(&mut operand, plan, &mut ledger)
                .unwrap_or_else(|(_, why)| panic!("admit and commit refused: {why:?}"));
        }

        struct FaultThenResumeSink<'a> {
            lives: &'a mut LevelLives,
            from: LevelInstance,
            to: LevelInstance,
            panic_on_first_notice: bool,
            phases: Vec<PublishPhase>,
            packets: Vec<StagedTransitPackets>,
            source_notices: Vec<Notice<ServerOccupant>>,
            dest_notices: Vec<Notice<ServerOccupant>>,
            departures: Vec<DepartureEvent>,
            post_nodes: Vec<u16>,
            pins_busy_on_resume: bool,
        }

        impl FaultThenResumeSink<'_> {
            fn note_phase(&mut self, phase: PublishPhase) {
                if self.phases.last() != Some(&phase) {
                    self.phases.push(phase);
                }
            }
        }

        impl TransferPublisher for FaultThenResumeSink<'_> {
            fn deliver_transit_packets(&mut self, packets: &[StagedTransitPackets]) {
                self.note_phase(PublishPhase::TransitPackets);
                self.packets.extend_from_slice(packets);
            }

            fn deliver_notices(
                &mut self,
                source: &[Notice<ServerOccupant>],
                dest: &[Notice<ServerOccupant>],
            ) {
                if self.panic_on_first_notice {
                    self.panic_on_first_notice = false;
                    panic!("simulated notice dispatch unwind");
                }
                self.note_phase(PublishPhase::Notices);
                self.source_notices.extend_from_slice(source);
                self.dest_notices.extend_from_slice(dest);
            }

            fn deliver_departures(&mut self, departures: &[DepartureEvent]) {
                self.note_phase(PublishPhase::Departures);
                assert_eq!(
                    self.lives.close(self.from),
                    Err(CloseRefused::Busy { pins: 1 })
                );
                assert_eq!(
                    self.lives.close(self.to),
                    Err(CloseRefused::Busy { pins: 1 })
                );
                self.pins_busy_on_resume = true;
                self.departures.extend_from_slice(departures);
            }

            fn post_teleport(&mut self, committed: &[CommittedNode]) {
                self.note_phase(PublishPhase::PostTeleport);
                assert_eq!(
                    self.lives.close(self.from),
                    Err(CloseRefused::Busy { pins: 1 })
                );
                assert_eq!(
                    self.lives.close(self.to),
                    Err(CloseRefused::Busy { pins: 1 })
                );
                self.post_nodes
                    .extend(committed.iter().map(|n| n.plan_index));
            }
        }

        let mut packets_delivered = Vec::new();
        let fault = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut sink = FaultThenResumeSink {
                lives: &mut lives,
                from: ow.instance,
                to: nether.instance,
                panic_on_first_notice: true,
                phases: Vec::new(),
                packets: Vec::new(),
                source_notices: Vec::new(),
                dest_notices: Vec::new(),
                departures: Vec::new(),
                post_nodes: Vec::new(),
                pins_busy_on_resume: false,
            };
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                ledger.publish_all(&mut sink);
            }));
            packets_delivered = sink.packets;
            assert!(res.is_err());
            panic!("propagate");
        }));
        assert!(fault.is_err());

        assert_eq!(packets_delivered.len(), 1);
        assert_eq!(ledger.len(), 1);
        assert_eq!(
            lives.close(ow.instance),
            Err(CloseRefused::Busy { pins: 1 })
        );
        assert_eq!(
            lives.close(nether.instance),
            Err(CloseRefused::Busy { pins: 1 })
        );
        let owed = ledger.owed_departures_for(ow);
        assert_eq!(owed.len(), 1);
        assert!(matches!(
            owed[0],
            DepartureEvent::Transferred(rec) if rec.id == EntityId::new(30).unwrap()
        ));
        assert!(ledger.owed_departures_for(other_ow).is_empty());

        let mut recovery = FaultThenResumeSink {
            lives: &mut lives,
            from: ow.instance,
            to: nether.instance,
            panic_on_first_notice: false,
            phases: Vec::new(),
            packets: Vec::new(),
            source_notices: Vec::new(),
            dest_notices: Vec::new(),
            departures: Vec::new(),
            post_nodes: Vec::new(),
            pins_busy_on_resume: false,
        };
        ledger.recover_for_level(other_ow, &mut recovery);
        assert_eq!(ledger.len(), 1);
        assert!(recovery.phases.is_empty());

        ledger.recover_for_level(ow, &mut recovery);

        assert!(recovery.packets.is_empty());
        assert_eq!(
            recovery.phases,
            [
                PublishPhase::Notices,
                PublishPhase::Departures,
                PublishPhase::PostTeleport,
            ]
        );
        assert!(recovery.pins_busy_on_resume);
        assert_eq!(recovery.departures.len(), 1);
        assert!(matches!(
            recovery.departures[0],
            DepartureEvent::Transferred(rec) if rec.id == EntityId::new(30).unwrap()
        ));
        assert_eq!(recovery.post_nodes, [1, 0]);
        assert!(ledger.is_empty());
        assert_eq!(lives.close(ow.instance), Ok(ow));
        assert_eq!(lives.close(nether.instance), Ok(nether));
    }

    #[test]
    fn a_dragon_transfer_allocates_nine_ids_registers_eight_dest_parts_and_retires_source_parts() {
        let mut steps = Steps::new();
        let ow = steps.overworld;
        let nether = steps.nether;
        let old_part_raws: [u32; DRAGON_PART_COUNT] = [101, 102, 103, 104, 105, 106, 107, 108];
        steps.spawn_with_parts_in(
            ow,
            100,
            &old_part_raws,
            vt::ENDER_DRAGON,
            uuid_of(100),
            default_pose(),
            grown_a_and_p(),
        );
        assert_eq!(steps.directory.len(), 1 + DRAGON_PART_COUNT);
        steps.drain_store_queues();

        assert_eq!(
            steps.run(actor(100)),
            [TransferOutcome::Completed { root: actor(100) }]
        );
        let done = &steps.completed[0];
        assert_eq!(done.included, [0]);
        assert!(done.excluded.is_empty());
        assert_pins_held_through_all_publish_hooks(done);
        assert_eq!(done.departures.len(), 1);
        assert!(matches!(
            done.departures[0],
            DepartureEvent::Transferred(rec) if rec.id == EntityId::new(100).unwrap()
        ));
        assert_eq!(steps.lives.pins(ow.instance), Some(0));
        assert_eq!(steps.lives.pins(nether.instance), Some(0));

        assert!(steps.store(ow.instance).is_empty());
        assert_eq!(steps.directory.route(EntityId::new(100).unwrap()), None);
        for old_part in old_part_raws {
            assert_eq!(
                steps.directory.route(EntityId::new(old_part).unwrap()),
                None
            );
        }

        let dest_dragon = done.dest_occupants[0];
        let dest_id = done.dest_ids[0].expect("new dragon wire id");
        let dest_parts = &done.dest_part_ids[0];
        assert_eq!(dest_parts.len(), DRAGON_PART_COUNT);
        for (i, &part_id) in dest_parts.iter().enumerate() {
            assert_eq!(part_id.get(), dest_id.get() + 1 + i as u32);
        }
        assert_eq!(steps.directory.len(), 1 + DRAGON_PART_COUNT);
        assert_eq!(steps.directory.route(dest_id), Some(nether.instance));
        assert_eq!(
            steps
                .store(nether.instance)
                .resolve_in(nether.instance, dest_id),
            Some(ServerTarget::Entity(DirectoryEntry {
                level: nether.instance,
                occupant: dest_dragon,
            }))
        );
        for (i, &part_id) in dest_parts.iter().enumerate() {
            assert_eq!(steps.directory.route(part_id), Some(nether.instance));
            assert_eq!(
                steps
                    .store(nether.instance)
                    .resolve_in(nether.instance, part_id),
                Some(ServerTarget::Part(PartAlias {
                    level: nether.instance,
                    dragon: dest_id,
                    dragon_occupant: dest_dragon,
                    part: i as u8,
                }))
            );
        }
        let dest_key = dest_dragon.entity_key().unwrap();
        assert_eq!(
            steps.store(nether.instance).parts_of(dest_key).count(),
            DRAGON_PART_COUNT
        );
        assert_eq!(
            order(steps.store(nether.instance).cold(dest_key).unwrap().tags()),
            ["p", "a"]
        );
        assert!(
            steps
                .store_mut(ow.instance)
                .notices_mut()
                .drain_released()
                .next()
                .is_none()
        );
        assert!(
            steps
                .store_mut(nether.instance)
                .notices_mut()
                .drain_released()
                .next()
                .is_none()
        );
        assert!(
            steps
                .store_mut(ow.instance)
                .departures_mut()
                .drain_released()
                .next()
                .is_none()
        );
        assert!(
            steps
                .store_mut(nether.instance)
                .departures_mut()
                .drain_released()
                .next()
                .is_none()
        );
    }

    #[derive(Default)]
    struct Registry {
        bodies: HashMap<PlayerKey, PlayerBody>,
    }

    impl Actors for Registry {
        fn mint_by_wire(&self, _id: EntityId) -> Option<ActorRef> {
            None
        }

        fn mint_by_uuid(&self, _level: LevelInstance, _uuid: u128) -> Option<ActorRef> {
            None
        }

        fn resolve_exact(&self, _actor: ActorRef) -> Result<Located, ActorResolveError> {
            Err(ActorResolveError::UnknownWire)
        }

        fn resolve_player_record(
            &self,
            _record: PlayerRecord,
        ) -> Result<PlayerKey, ActorResolveError> {
            Err(ActorResolveError::RecordExpired)
        }

        fn mint_player_body(&self, key: PlayerKey) -> Option<PlayerBody> {
            self.bodies.get(&key).copied()
        }
    }

    struct ServerFixture {
        lives: LevelLives,
        dir: ServerDirectory,
        store: Store,
    }

    impl ServerFixture {
        fn new(level: LevelKey) -> Self {
            let mut lives = LevelLives::default();
            let lt = lives.open(level);
            Self {
                lives,
                dir: ServerDirectory::default(),
                store: Store::new(lt),
            }
        }

        fn spawn(&mut self, raw: u32, kind: EntityTypeKey) -> ServerOccupant {
            let pos = Vec3::new(0.0, 64.0, 0.0);
            let base = EntityBase::new(
                EntityId::new(raw).unwrap(),
                kind,
                [0, 0, 0, raw as i32],
                pos,
                DEFAULT_MAX_AIR,
            );
            let bounds = Aabb::new(pos, pos.add_vector(Vec3::new(1.0, 1.0, 1.0)));
            let pin = self.lives.pin(self.store.lifetime()).expect("open");
            let key = self
                .store
                .edit_server_direct(&mut self.dir, pin)
                .spawn(base, ColdBase::new(), bounds, false)
                .expect("spawn");
            ServerOccupant::Entity(key)
        }

        fn set_health(&mut self, at: ServerOccupant, health: f32) {
            let pin = self.lives.pin(self.store.lifetime()).expect("open");
            let mut edit = self.store.edit_server_direct(&mut self.dir, pin);
            let mut synced = edit.synced(at).expect("a live entity");
            let mut view = synced.view::<LivingEntityC>().expect("a living entity");
            assert_eq!(
                view.set(LivingEntityC::DATA_HEALTH_ID, health),
                Changed::Changed
            );
        }

        fn register_player(&mut self, pb: PlayerBody, state: PlayerSyncedBody) {
            let pin = self.lives.pin(self.store.lifetime()).expect("open");
            self.store
                .edit_server_direct(&mut self.dir, pin)
                .register_player_body(pb, state)
                .expect("register player");
        }
    }

    fn health_of(store: &Store, at: ServerOccupant) -> Option<f32> {
        store
            .body(at.entity_key().unwrap())
            .and_then(FamilyBody::health)
    }

    #[test]
    fn two_dragons_of_one_kind_get_different_movement_modes_in_the_same_tick() {
        let mut fx = ServerFixture::new(LevelKey::END);
        let (dying, alive) = (fx.spawn(1, vt::ENDER_DRAGON), fx.spawn(2, vt::ENDER_DRAGON));
        for dragon in [dying, alive] {
            let key = dragon.entity_key().unwrap();
            assert!(matches!(fx.store.body(key), Some(FamilyBody::Dragon(_))));
        }
        fx.set_health(dying, 0.0);
        fx.set_health(alive, 200.0);
        assert_eq!(health_of(&fx.store, dying), Some(0.0));
        assert_eq!(health_of(&fx.store, alive), Some(200.0));
        let registry = Registry::default();
        let spec = kind_spec(vt::ENDER_DRAGON).expect("the generated catalogue lists the dragon");
        assert_eq!(
            spec.traits.move_sim,
            MoveSimRule::IfDeadOrDying {
                then: MoveSim::ServerAndClient,
                otherwise: MoveSim::AuthoritativeSide
            }
        );
        let graph = RidingGraph::<ServerOccupant>::new();
        {
            let facts = ServerFacts::new(fx.store.view(), &registry);
            for dragon in [dying, alive] {
                assert_eq!(facts.kind(dragon), vt::ENDER_DRAGON);
                assert!(facts.is_mob(dragon));
                assert_eq!(facts.move_sim_rule(dragon), spec.traits.move_sim);
            }
            assert!(facts.dead_or_dying(dying) && !facts.dead_or_dying(alive));
            assert_eq!(move_sim(dying, &facts), MoveSim::ServerAndClient);
            assert_eq!(move_sim(alive, &facts), MoveSim::AuthoritativeSide);
            assert!(can_simulate_movement(&graph, dying, Side::Server, &facts));
            assert!(can_simulate_movement(&graph, alive, Side::Server, &facts));
            assert!(!facts.dead_or_dying(ent(99)));
        }
        fx.set_health(alive, 0.0);
        let facts = ServerFacts::new(fx.store.view(), &registry);
        assert_eq!(move_sim(alive, &facts), MoveSim::ServerAndClient);
    }

    #[test]
    fn a_player_body_answers_only_while_its_record_holds_that_exact_body() {
        let current = body(0, 2);
        let stale = body(0, 1);
        let (now, old) = (
            ServerOccupant::Player(current),
            ServerOccupant::Player(stale),
        );
        let mut fx = ServerFixture::new(LevelKey::OVERWORLD);
        for registered in [current, stale] {
            fx.register_player(registered, PlayerSyncedBody::with_health(0.0));
        }
        let mut registry = Registry::default();
        registry.bodies.insert(current.key, current);
        let facts = ServerFacts::new(fx.store.view(), &registry);
        for occupant in [now, old] {
            assert_eq!(facts.kind(occupant), vt::PLAYER);
            assert!(facts.is_player(occupant) && !facts.is_local_player(occupant));
            assert!(!facts.is_mob(occupant));
        }
        assert!(facts.dead_or_dying(now) && !facts.dead_or_dying(old));
    }

    #[test]
    fn a_vehicle_move_is_accepted_only_from_the_controlling_sender() {
        let mut fx = ServerFixture::new(LevelKey::OVERWORLD);
        let boat = fx.spawn(1, vt::OAK_BOAT);
        let zombie = fx.spawn(2, vt::ZOMBIE);
        let chicken = fx.spawn(3, vt::CHICKEN);
        let acting = player(0);
        let mut registry = Registry::default();
        let acting_body = acting.player().unwrap();
        registry.bodies.insert(acting_body.key, acting_body);
        let server_rules = Rules {
            seat_limit: 2,
            ..rules(Side::Server)
        };
        let mut graph = RidingGraph::new();
        graph
            .start_riding(zombie, boat, false, &server_rules)
            .unwrap();
        graph
            .start_riding(acting, boat, false, &server_rules)
            .unwrap();
        graph
            .start_riding(chicken, zombie, false, &rules(Side::Server))
            .unwrap();
        let facts = ServerFacts::new(fx.store.view(), &registry);
        assert_eq!(graph.passengers_of(boat), [acting, zombie]);
        assert_eq!(
            graph.all_passengers_preorder(boat),
            [acting, zombie, chicken]
        );
        assert_eq!(graph.root_of(chicken), boat);
        assert_eq!(graph.controlling(boat, &facts), Some(acting));
        assert_eq!(graph.controlled_root(acting, &facts), Some(boat));
        assert_eq!(graph.controlling(zombie, &facts), Some(chicken));
        let accepts = |sender, vehicle| graph.controlling(vehicle, &facts) == Some(sender);
        assert!(accepts(acting, boat));
        assert!(!accepts(player(5), boat));
        assert!(!accepts(acting, zombie));
        assert!(!accepts(zombie, boat));
        assert!(!can_simulate_movement(&graph, boat, Side::Server, &facts));
    }

    struct Level;

    impl WorldRead for Level {
        fn is_loaded(&self, _pos: BlockPos) -> bool {
            true
        }

        fn block_state_id(&self, _pos: BlockPos) -> u32 {
            0
        }

        fn within_world_border(&self, _pos: Vec3) -> bool {
            true
        }

        fn min_build_height(&self) -> i32 {
            -64
        }

        fn max_build_height(&self) -> i32 {
            320
        }
    }

    #[derive(Default)]
    struct Fx {
        particles: Vec<u32>,
    }

    impl LocalFx for Fx {
        fn particle(&mut self, particle_id: u32, _pos: Vec3, _vel: Vec3) {
            self.particles.push(particle_id);
        }

        fn sound(&mut self, _sound_id: u32, _pos: Vec3, _volume: f32, _pitch: f32) {}
    }

    #[derive(Default)]
    struct Retired {
        reason: Option<RetireReason>,
    }

    impl Retire for Retired {
        fn retire(&mut self, reason: RetireReason) {
            self.reason = Some(reason);
        }

        fn is_retired(&self) -> bool {
            self.reason.is_some()
        }
    }

    #[derive(Default)]
    struct Outcomes {
        blocks: Vec<(i32, i32, i32, u32)>,
        explosions: Vec<f32>,
        spawns: Vec<EntityTypeKey>,
        drops: u32,
    }

    impl ServerOutcomes for Outcomes {
        fn set_block_state(&mut self, pos: BlockPos, state_id: u32) -> bool {
            self.blocks.push((pos.x, pos.y, pos.z, state_id));
            true
        }

        fn explode(&mut self, _pos: Vec3, radius: f32, _causes_fire: bool) {
            self.explosions.push(radius);
        }

        fn spawn_entity(&mut self, kind: EntityTypeKey, _pos: Vec3, _vel: Vec3) {
            self.spawns.push(kind);
        }

        fn drop_item(&mut self, _stack: ItemStack, _pos: Vec3) {
            self.drops += 1;
        }

        fn deal_damage(&mut self, _target_id: u32, _damage_type: u32, _amount: f32) -> bool {
            false
        }
    }

    #[test]
    fn a_server_turn_reaches_outcomes_and_a_client_turn_has_none() {
        let level = Level;
        let (mut fx, mut retired, mut outcomes) =
            (Fx::default(), Retired::default(), Outcomes::default());
        {
            let mut cx =
                TurnCx::<ServerSide>::server_side(&level, &mut fx, &mut retired, &mut outcomes);
            assert_eq!(cx.side(), Side::Server);
            assert!(cx.outcomes().set_block_state(BlockPos::new(1, 2, 3), 9));
            cx.outcomes().explode(Vec3::new(0.5, 64.0, 0.5), 3.0, false);
            cx.outcomes().spawn_entity(
                vt::ZOMBIE,
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(0.0, 0.0, 0.0),
            );
            assert!(!cx.outcomes().deal_damage(1, 2, 3.0));
            assert!(cx.server().is_some());
            cx.fx
                .particle(4, Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.0, 0.0, 0.0));
            cx.retire.retire(RetireReason::Killed);
        }
        assert_eq!(outcomes.blocks, [(1, 2, 3, 9)]);
        assert_eq!(
            (
                outcomes.explosions.as_slice(),
                outcomes.spawns.as_slice(),
                outcomes.drops
            ),
            ([3.0].as_slice(), [vt::ZOMBIE].as_slice(), 0)
        );
        assert_eq!(
            (fx.particles.as_slice(), retired.reason),
            ([4].as_slice(), Some(RetireReason::Killed))
        );
        let (mut fx, mut retired) = (Fx::default(), Retired::default());
        let mut client = TurnCx::<ClientSide>::client_side(&level, None, &mut fx, &mut retired);
        assert_eq!(client.side(), Side::Client);
        assert!(client.server().is_none());
        assert!(client.interp.is_none());
    }

    /// I-LVL.5 over any loaned part: open, run, park, run parked, resume, finish, each through the one scope.
    fn level_loan_lifecycle<L: crate::game::server_side::level_loan::LevelLoanParts>(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        id: crate::game::server_side::levels::LevelId,
    ) -> Result<bool, crate::game::server_side::level_loan::LoanFault> {
        use crate::game::server_side::level_loan::LevelLoanScope;
        use crate::game::server_side::levels::LevelId;
        let mut scope = match LevelLoanScope::<L>::open(game, lp, id) {
            Ok(scope) => scope,
            Err(why) => panic!("the loan did not open: {why:?}"),
        };
        scope.run(|_, _, _| ())?;
        scope.park()?;
        let installed = scope.run_parked(|g, lp| LevelId::loaded(lp, g, id.key.dim) == Some(id))?;
        scope.resume()?;
        scope.run(|_, _, _| ())?;
        scope.finish()?;
        Ok(installed)
    }

    #[test]
    #[ignore = "daily"]
    fn level_loan_scope_parks_resumes_and_finishes_on_its_level() {
        use crate::game::native_entity_refs::tests::with_game;
        use crate::game::server_side::levels::LevelId;
        use sunrise_gameplay_common::game::Dim;
        with_game(|game| {
            game.with_turn(|game, lp| {
                let id = LevelId::loaded(lp, game, Dim::Overworld).expect("the overworld is open");
                let lived =
                    level_loan_lifecycle::<sunrise_level::world::loan::RandomLoan>(game, lp, id);
                assert!(matches!(lived, Ok(true)), "{lived:?}");
            });
        });
    }
}
