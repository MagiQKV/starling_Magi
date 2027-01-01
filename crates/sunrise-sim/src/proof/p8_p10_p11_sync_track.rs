//! P8 receive order, P10 tracker order and handoff, P11 identity slots through the real entity store.
#[cfg(test)]
mod tests {
    use crate::lan::entity::DirtyBatch;
    use crate::lan::player_record::PlayerBody;
    use crate::lan::track::{
        Audience, ConnIncarnation, DataEntry, Delivery, PairingInputs, PairingSnapshot,
        ScopeSegment, SentState, TrackClock, TrackKey, TrackOrder, TrackOutput, TrackTag,
        TrackedRow, TrackerMap, TrackerMapUndo, TrackerUndo, TrackingView, ViewerCaps,
        data_needs_split, project_data_entries,
    };
    use crate::store::base::{DEFAULT_MAX_AIR, EntityBase};
    use crate::store::classes_generated::{
        CanonicalId, ClassId, Consumer, DefaultExpr, DisplayC, EffectId, ItemEntityC,
        LivingEntityC, class_spec,
    };
    use crate::store::cold::ColdBase;
    use crate::store::entity_store::{
        DISPLAY_LATCH_START_TICK, EntityStore, FamilyBody, ItemBody, ServerEdit,
    };
    use crate::store::journal::{CommitOutcome, Inverse};
    use crate::store::key::EntityKey;
    use crate::store::level_lifetime::{LevelLives, LevelPin, LevelRegistryPin};
    use crate::store::occupant::ServerOccupant;
    use crate::store::owner::ServerDirectory;
    use crate::store::synced::identity::{IdentityAssign, IdentitySlotValue, SlotIdentity};
    use crate::store::synced::receive::{
        ReceiveCallbacks, ReceiveError, SyncedPackSource, SyncedReceiveTarget, SyncedWireValue,
        WireSyncedEntry, apply_entity_data, assign_wire_plain, identified_is_default,
        pack_non_default,
    };
    use crate::store::synced::types::{
        Changed, Identified, SlotItemStack, SlotParticle, SlotParticles, SyncedHeader,
    };
    use crate::store::synced::write::SyncedSnapshotValue;
    use mod_api::__private::entity_types as vt;
    use mod_api::{EntityId, EntityTypeKey};
    use smallvec::SmallVec;
    use std::collections::HashSet;
    use std::sync::Arc;
    use sunrise_core::LevelKey;
    use sunrise_core::geometry::{Aabb, Vec3};
    use sunrise_protocol::entity_data::{Particle, ParticleData, Particles, Value};
    use sunrise_protocol::item::Stack;
    use sunrise_protocol::packets::play::{
        AddEntity, AttributeSnapshot, Clientbound, SetEntityMotion,
    };

    type Occ = ServerOccupant;
    type Store = EntityStore<Occ>;

    struct Harness {
        lives: LevelLives,
        dir: ServerDirectory,
        store: Store,
    }

    impl Harness {
        fn new() -> Self {
            let mut lives = LevelLives::default();
            let lifetime = lives.open(LevelKey::OVERWORLD);
            Self {
                lives,
                dir: ServerDirectory::default(),
                store: Store::new(lifetime),
            }
        }

        fn pin(&self) -> LevelPin {
            self.lives
                .pin(self.store.lifetime())
                .expect("open instance")
        }

        fn scoped(&mut self) -> ServerEdit<'_> {
            let pin = self.pin();
            self.store.edit_server(&mut self.dir, pin)
        }

        fn direct(&mut self) -> ServerEdit<'_> {
            let pin = self.pin();
            self.store.edit_server_direct(&mut self.dir, pin)
        }
    }

    fn pos() -> Vec3 {
        Vec3::new(1.0, 64.0, 1.0)
    }

    fn base_of(id: u32, kind: EntityTypeKey) -> EntityBase {
        EntityBase::new(
            EntityId::new(id).expect("nonzero entity id"),
            kind,
            [0, 0, 0, id as i32],
            pos(),
            DEFAULT_MAX_AIR,
        )
    }

    fn bounds() -> Aabb {
        Aabb::new(pos(), pos().add_vector(Vec3::new(0.5, 0.5, 0.5)))
    }

    fn spawn(h: &mut Harness, id: u32, kind: EntityTypeKey) -> EntityKey {
        h.direct()
            .spawn(base_of(id, kind), ColdBase::new(), bounds(), false)
            .expect("spawn")
    }

    fn spawn_with(h: &mut Harness, id: u32, kind: EntityTypeKey, body: FamilyBody) -> EntityKey {
        h.direct()
            .spawn_with_body(base_of(id, kind), ColdBase::new(), bounds(), body, false)
            .expect("spawn")
    }

    fn spawn_item_holding(h: &mut Harness, id: u32, stack: SlotItemStack) -> EntityKey {
        let body = FamilyBody::Item(ItemBody::with_item(Identified::fresh(stack)));
        spawn_with(h, id, vt::ITEM, body)
    }

    fn item_of(store: &Store, key: EntityKey) -> &Identified<SlotItemStack> {
        &store
            .body(key)
            .and_then(FamilyBody::item)
            .expect("item slots")
            .data_item
    }

    fn particles_of(store: &Store, key: EntityKey) -> &Identified<SlotParticles> {
        &store
            .body(key)
            .and_then(FamilyBody::living)
            .expect("living slots")
            .data_effect_particles
    }

    fn slot_dirty(store: &Store, key: EntityKey, index: u8) -> bool {
        store
            .body(key)
            .expect("body")
            .header()
            .is_dirty(SyncedHeader::bit_of(index))
    }

    struct OneSlot<'a, T: IdentitySlotValue> {
        index: u8,
        serializer: i32,
        slot: &'a Identified<T>,
        default: T,
    }

    impl<T: IdentitySlotValue> SyncedPackSource for OneSlot<'_, T> {
        fn entry(&self, index: u8) -> Option<WireSyncedEntry> {
            (index == self.index)
                .then(|| WireSyncedEntry::of_identified(index, self.serializer, self.slot))
        }

        fn is_default(&self, index: u8) -> Option<bool> {
            (index == self.index).then(|| identified_is_default(self.slot, &self.default))
        }
    }

    fn packed<T: IdentitySlotValue>(
        index: u8,
        serializer: i32,
        slot: &Identified<T>,
        default: T,
    ) -> Vec<WireSyncedEntry> {
        let mut out = Vec::new();
        pack_non_default(
            [index],
            &OneSlot {
                index,
                serializer,
                slot,
                default,
            },
            &mut out,
        );
        out
    }

    fn item_packed(store: &Store, key: EntityKey) -> Vec<WireSyncedEntry> {
        packed(8, 7, item_of(store, key), SlotItemStack::empty())
    }

    fn particles_packed(store: &Store, key: EntityKey) -> Vec<WireSyncedEntry> {
        packed(10, 17, particles_of(store, key), SlotParticles::new())
    }

    fn assign_item_in(
        edit: &mut ServerEdit<'_>,
        key: EntityKey,
        assign: IdentityAssign<SlotItemStack>,
    ) -> Changed {
        let mut synced = edit
            .synced(ServerOccupant::Entity(key))
            .expect("live entity");
        let mut view = synced.view::<ItemEntityC>().expect("item class");
        view.assign(ItemEntityC::DATA_ITEM, assign)
    }

    fn shrink_in(edit: &mut ServerEdit<'_>, key: EntityKey, count: i32) {
        let mut synced = edit
            .synced(ServerOccupant::Entity(key))
            .expect("live entity");
        let mut view = synced.view::<ItemEntityC>().expect("item class");
        view.mutate_held(ItemEntityC::DATA_ITEM, |stack| stack.shrink(count));
    }

    fn grow_in(edit: &mut ServerEdit<'_>, key: EntityKey, count: i32) {
        let mut synced = edit
            .synced(ServerOccupant::Entity(key))
            .expect("live entity");
        let mut view = synced.view::<ItemEntityC>().expect("item class");
        view.mutate_held(ItemEntityC::DATA_ITEM, |stack| stack.grow(count));
    }

    fn assign_particles(h: &mut Harness, key: EntityKey, list: SlotParticles) -> Changed {
        let mut edit = h.direct();
        let mut synced = edit
            .synced(ServerOccupant::Entity(key))
            .expect("live entity");
        let mut view = synced.view::<LivingEntityC>().expect("living class");
        view.assign(
            LivingEntityC::DATA_EFFECT_PARTICLES,
            IdentityAssign::Distinct(list),
        )
    }

    #[test]
    fn an_absent_item_assigns_the_canonical_default_and_stays_clean() {
        let mut h = Harness::new();
        let key = spawn(&mut h, 1, vt::ITEM);
        let mut edit = h.scoped();
        assert_eq!(
            assign_item_in(&mut edit, key, IdentityAssign::CanonicalDefault),
            Changed::Unchanged
        );
        assert!(!slot_dirty(edit.store(), key, 8));
        assert!(item_packed(edit.store(), key).is_empty());
        assert_eq!(
            assign_item_in(&mut edit, key, IdentityAssign::ReuseCurrent),
            Changed::Unchanged
        );
        assert!(!slot_dirty(edit.store(), key, 8) && item_packed(edit.store(), key).is_empty());
        assert!(edit.store().journal().inverse().is_empty());
        assert!(edit.abort());
    }

    #[test]
    fn a_distinct_equal_content_stack_changes_dirties_and_packs() {
        let mut h = Harness::new();
        let key = spawn(&mut h, 1, vt::ITEM);
        let mut edit = h.scoped();
        let changed = assign_item_in(
            &mut edit,
            key,
            IdentityAssign::Distinct(SlotItemStack::empty()),
        );
        assert_eq!(changed, Changed::Changed);
        assert!(slot_dirty(edit.store(), key, 8));
        assert!(matches!(
            item_of(edit.store(), key).identity(),
            SlotIdentity::Instance(_)
        ));
        let entries = item_packed(edit.store(), key);
        assert_eq!(entries.len(), 1);
        assert_eq!(
            (entries[0].index, entries[0].serializer, &entries[0].value),
            (8, 7, &Value::Item(None))
        );
        assert_eq!(edit.store().journal().inverse().len(), 1);
        assert!(edit.abort());
    }

    #[test]
    fn aborting_a_distinct_assignment_restores_the_canonical_empty_stack() {
        let mut h = Harness::new();
        let key = spawn(&mut h, 1, vt::ITEM);
        let canonical = SlotIdentity::Canonical(CanonicalId::EmptyStack);
        {
            let mut edit = h.scoped();
            assign_item_in(
                &mut edit,
                key,
                IdentityAssign::Distinct(SlotItemStack::empty()),
            );
            assert!(edit.abort());
        }
        assert_eq!(item_of(&h.store, key).identity(), canonical);
        assert!(!slot_dirty(&h.store, key, 8));
        assert!(item_packed(&h.store, key).is_empty());

        {
            let mut edit = h.scoped();
            assert_eq!(
                assign_item_in(
                    &mut edit,
                    key,
                    IdentityAssign::Distinct(SlotItemStack::new(3, 2))
                ),
                Changed::Changed
            );
            assert_eq!(
                edit.view()
                    .body(key)
                    .and_then(FamilyBody::item)
                    .map(|slots| slots.data_item.value().count()),
                Some(2)
            );
        }
        assert_eq!(item_of(&h.store, key).identity(), canonical);
        assert!(item_of(&h.store, key).value().is_empty());
        assert!(!slot_dirty(&h.store, key, 8));
        assert!(h.store.journal().is_empty());
        assert_eq!(h.store.barrier().journals(), 0);
    }

    #[test]
    fn aborting_the_first_in_place_shrink_restores_count_identity_and_clean_state() {
        let mut h = Harness::new();
        let key = spawn_item_holding(&mut h, 1, SlotItemStack::new(3, 5));
        let identity = item_of(&h.store, key).identity();
        assert!(matches!(identity, SlotIdentity::Instance(_)));
        assert!(!slot_dirty(&h.store, key, 8));

        {
            let mut edit = h.scoped();
            shrink_in(&mut edit, key, 2);
            shrink_in(&mut edit, key, 1);
            assert_eq!(item_of(edit.store(), key).value().count(), 2);
            assert_eq!(item_of(edit.store(), key).identity(), identity);
            assert!(!slot_dirty(edit.store(), key, 8));
            assert_eq!(edit.store().journal().inverse().len(), 1);
            assert!(matches!(
                &edit.store().journal().inverse()[0],
                Inverse::Synced {
                    slot: 8,
                    was: SyncedSnapshotValue::IdentifiedItem { .. },
                    was_dirty: false,
                    ..
                }
            ));
            assert!(edit.abort());
        }
        assert_eq!(item_of(&h.store, key).value().count(), 5);
        assert_eq!(item_of(&h.store, key).identity(), identity);
        assert!(!slot_dirty(&h.store, key, 8));
        assert!(h.store.journal().is_empty());

        {
            let mut edit = h.scoped();
            shrink_in(&mut edit, key, 4);
            assert_eq!(edit.journal_depth(), 1);
            assert_eq!(
                edit.view()
                    .body(key)
                    .and_then(FamilyBody::item)
                    .map(|slots| slots.data_item.value().count()),
                Some(1)
            );
        }
        assert_eq!(item_of(&h.store, key).value().count(), 5);
        assert_eq!(item_of(&h.store, key).identity(), identity);
        assert!(!slot_dirty(&h.store, key, 8));
        assert!(h.store.journal().is_empty());
        assert_eq!(h.store.barrier().journals(), 0);
        assert!(h.store.level_at_rest().is_some());
    }

    #[test]
    fn aborting_a_mutation_or_replacement_of_a_zero_count_stack_preserves_its_backing_item() {
        let mut h = Harness::new();
        let mut raw = Stack::new(42, 2);
        raw.removed.push(7);
        let key = spawn_item_holding(&mut h, 1, SlotItemStack::from_stack(Some(raw)));
        let identity = item_of(&h.store, key).identity();
        shrink_in(&mut h.direct(), key, 2);
        assert_eq!(item_of(&h.store, key).value().count(), 0);
        assert!(item_of(&h.store, key).value().is_empty());
        assert!(item_of(&h.store, key).value().stack().is_none());

        {
            let mut edit = h.scoped();
            grow_in(&mut edit, key, 4);
            assert_eq!(item_of(edit.store(), key).value().count(), 4);
            assert!(matches!(
                &edit.store().journal().inverse()[0],
                Inverse::Synced {
                    slot: 8,
                    was: SyncedSnapshotValue::IdentifiedItem {
                        identity: captured,
                        ..
                    },
                    was_dirty: false,
                    ..
                } if *captured == identity
            ));
            assert!(edit.abort());
        }
        assert_eq!(item_of(&h.store, key).value().count(), 0);
        assert_eq!(item_of(&h.store, key).identity(), identity);
        assert!(!slot_dirty(&h.store, key, 8));

        grow_in(&mut h.direct(), key, 3);
        let restored = item_of(&h.store, key)
            .value()
            .stack()
            .expect("backing stack survives mutate_held abort");
        assert_eq!((restored.item, restored.count), (42, 3));
        assert_eq!(restored.removed, [7]);

        shrink_in(&mut h.direct(), key, 3);
        assert_eq!(item_of(&h.store, key).value().count(), 0);
        {
            let mut edit = h.scoped();
            assert_eq!(
                assign_item_in(
                    &mut edit,
                    key,
                    IdentityAssign::Distinct(SlotItemStack::new(99, 1)),
                ),
                Changed::Changed
            );
            assert!(matches!(
                &edit.store().journal().inverse()[0],
                Inverse::Synced {
                    slot: 8,
                    was: SyncedSnapshotValue::IdentifiedItem {
                        identity: captured,
                        ..
                    },
                    was_dirty: false,
                    ..
                } if *captured == identity
            ));
            assert!(edit.abort());
        }
        assert_eq!(item_of(&h.store, key).value().count(), 0);
        assert_eq!(item_of(&h.store, key).identity(), identity);
        assert!(!slot_dirty(&h.store, key, 8));

        grow_in(&mut h.direct(), key, 3);
        let restored = item_of(&h.store, key)
            .value()
            .stack()
            .expect("backing stack survives assign abort");
        assert_eq!((restored.item, restored.count), (42, 3));
        assert_eq!(restored.removed, [7]);
    }

    #[test]
    fn a_distinct_empty_particle_list_equals_the_empty_default() {
        let mut h = Harness::new();
        let key = spawn(&mut h, 1, vt::ZOMBIE);
        assert_eq!(
            assign_particles(&mut h, key, SlotParticles::new()),
            Changed::Unchanged
        );
        assert!(!slot_dirty(&h.store, key, 10));
        assert!(particles_packed(&h.store, key).is_empty());
        let one = SlotParticles(vec![Identified::fresh(SlotParticle::default())]);
        assert_eq!(assign_particles(&mut h, key, one), Changed::Changed);
        assert!(slot_dirty(&h.store, key, 10));
        assert_eq!(particles_packed(&h.store, key).len(), 1);

        assert_eq!(
            assign_particles(&mut h, key, SlotParticles::new()),
            Changed::Changed
        );
        assert!(matches!(
            particles_of(&h.store, key).identity(),
            SlotIdentity::Instance(_)
        ));
        assert!(particles_of(&h.store, key).value().is_empty());
        assert!(particles_packed(&h.store, key).is_empty());
    }

    #[test]
    fn copy_of_an_empty_stack_is_canonical_and_the_fireball_default_is_virtual() {
        assert!(matches!(
            IdentityAssign::copy_of(&SlotItemStack::empty()),
            IdentityAssign::CanonicalDefault
        ));
        let stack = SlotItemStack::new(3, 2);
        match IdentityAssign::copy_of(&stack) {
            IdentityAssign::Distinct(copy) => assert_eq!(copy, stack),
            other => panic!("a non-empty copy is distinct, got {other:?}"),
        }
        let slot = &class_spec(ClassId::Fireball).slots[0];
        assert_eq!(slot.index, 8);
        assert_eq!(slot.default, DefaultExpr::VirtualDefaultItem);
    }

    struct Wire {
        width: f32,
        height: f32,
        glow: i32,
    }

    impl SyncedReceiveTarget for Wire {
        fn serializer_of(&self, index: u8) -> Option<i32> {
            match index {
                20 | 21 => Some(3),
                22 => Some(1),
                _ => None,
            }
        }

        fn assign_wire(&mut self, index: u8, value: SyncedWireValue) -> bool {
            match index {
                20 => assign_wire_plain(&mut self.width, value),
                21 => assign_wire_plain(&mut self.height, value),
                22 => assign_wire_plain(&mut self.glow, value),
                _ => false,
            }
        }
    }

    #[derive(Default)]
    struct Calls {
        assigned: Vec<u8>,
        effects: Vec<EffectId>,
        culling_reads: Vec<(f32, f32)>,
        batch_ends: u32,
        final_dimensions: Option<(f32, f32)>,
    }

    impl ReceiveCallbacks<Wire> for Calls {
        fn on_assign(&mut self, target: &mut Wire, index: u8) {
            self.assigned.push(index);
            let spec = class_spec(ClassId::Display)
                .slots
                .iter()
                .find(|slot| slot.index == index)
                .unwrap();
            self.effects.extend_from_slice(spec.on_assign);
            if spec.on_assign.contains(&EffectId::DisplayUpdateCulling) {
                self.culling_reads.push((target.width, target.height));
            }
        }

        fn on_batch_end(&mut self, target: &mut Wire) {
            self.batch_ends += 1;
            self.final_dimensions = Some((target.width, target.height));
        }
    }

    fn entry(index: u8, serializer: i32, value: Value) -> WireSyncedEntry {
        WireSyncedEntry {
            index,
            serializer,
            value,
        }
    }

    #[test]
    fn a_width_height_packet_recomputes_culling_twice_in_order_even_when_equal() {
        let mut wire = Wire {
            width: 1.0,
            height: 2.0,
            glow: -1,
        };
        let mut calls = Calls::default();
        let packet = vec![
            entry(20, 3, Value::Float(1.0)),
            entry(21, 3, Value::Float(2.0)),
        ];
        assert_eq!(apply_entity_data(&mut wire, packet, &mut calls), Ok(()));
        assert_eq!(calls.assigned, [20, 21]);
        assert_eq!(
            calls.effects,
            [
                EffectId::DisplayUpdateCulling,
                EffectId::DisplayUpdateCulling
            ]
        );
        assert_eq!(calls.culling_reads, [(1.0, 2.0), (1.0, 2.0)]);
        assert_eq!(calls.batch_ends, 1);
        assert_eq!((wire.width, wire.height), (1.0, 2.0));
    }

    #[test]
    fn a_culling_hook_observes_the_width_before_the_height_arrives() {
        let mut wire = Wire {
            width: 1.0,
            height: 2.0,
            glow: -1,
        };
        let mut calls = Calls::default();
        let packet = vec![
            entry(20, 3, Value::Float(5.0)),
            entry(21, 3, Value::Float(7.0)),
        ];
        assert_eq!(apply_entity_data(&mut wire, packet, &mut calls), Ok(()));
        assert_eq!(calls.assigned, [20, 21]);
        assert_eq!(calls.culling_reads, [(5.0, 2.0), (5.0, 7.0)]);
        assert_eq!(calls.final_dimensions, Some((5.0, 7.0)));
        assert_eq!(calls.batch_ends, 1);

        let mut reversed = Calls::default();
        let packet = vec![
            entry(21, 3, Value::Float(9.0)),
            entry(20, 3, Value::Float(8.0)),
        ];
        assert_eq!(apply_entity_data(&mut wire, packet, &mut reversed), Ok(()));
        assert_eq!(reversed.assigned, [21, 20]);
        assert_eq!(reversed.culling_reads, [(5.0, 9.0), (8.0, 9.0)]);
    }

    #[test]
    fn a_glow_color_alone_runs_no_render_state_effect() {
        let glow = class_spec(ClassId::Display)
            .slots
            .iter()
            .find(|slot| slot.index == 22)
            .unwrap();
        assert!(glow.on_set.is_empty() && glow.on_assign.is_empty());
        assert_eq!(glow.consumers, [Consumer::Live]);
        let mut wire = Wire {
            width: 0.0,
            height: 0.0,
            glow: -1,
        };
        let mut calls = Calls::default();
        apply_entity_data(
            &mut wire,
            vec![entry(22, 1, Value::Int(0xFF00))],
            &mut calls,
        )
        .unwrap();
        assert_eq!(
            (
                wire.glow,
                calls.assigned.as_slice(),
                calls.effects.is_empty(),
                calls.culling_reads.is_empty()
            ),
            (0xFF00, [22].as_slice(), true, true)
        );
    }

    #[test]
    fn a_serializer_mismatch_stops_the_batch_without_ending_it() {
        let mut wire = Wire {
            width: 0.0,
            height: 0.0,
            glow: -1,
        };
        let mut calls = Calls::default();
        let packet = vec![
            entry(20, 3, Value::Float(4.0)),
            entry(21, 1, Value::Float(5.0)),
        ];
        assert_eq!(
            apply_entity_data(&mut wire, packet, &mut calls),
            Err(ReceiveError::SerializerMismatch {
                index: 21,
                expected: 3,
                got: 1
            })
        );
        assert_eq!(
            (calls.assigned.as_slice(), calls.batch_ends),
            ([20].as_slice(), 0)
        );
        assert_eq!(
            apply_entity_data(&mut wire, vec![entry(99, 3, Value::Float(0.0))], &mut calls),
            Err(ReceiveError::UnknownSlot(99))
        );
        assert_eq!(
            apply_entity_data(&mut wire, vec![entry(20, 3, Value::Int(1))], &mut calls),
            Err(ReceiveError::ValueMismatch(20))
        );
    }

    #[test]
    fn a_forced_start_delta_dirties_on_an_equal_value_and_a_plain_set_does_not() {
        let mut h = Harness::new();
        let key = spawn(&mut h, 1, vt::TEXT_DISPLAY);
        {
            let mut edit = h.direct();
            let mut synced = edit
                .synced(ServerOccupant::Entity(key))
                .expect("live entity");
            let mut view = synced.view::<DisplayC>().expect("display class");
            view.set_forced(
                DisplayC::DATA_TRANSFORMATION_INTERPOLATION_START_DELTA_TICKS_ID,
                0,
            );
            assert_eq!(view.set(DisplayC::DATA_WIDTH_ID, 0.0), Changed::Unchanged);
            assert_eq!(view.set(DisplayC::DATA_WIDTH_ID, -0.0), Changed::Changed);
            assert_eq!(
                view.set(DisplayC::DATA_WIDTH_ID, f32::NAN),
                Changed::Changed
            );
            assert_eq!(
                view.set(DisplayC::DATA_WIDTH_ID, f32::NAN),
                Changed::Unchanged
            );
        }
        assert!(slot_dirty(&h.store, key, 8) && slot_dirty(&h.store, key, 20));
        assert!(!slot_dirty(&h.store, key, 21));
        let display = h
            .store
            .body(key)
            .and_then(FamilyBody::display_body)
            .expect("display body");
        assert_eq!(display.latch_flags, DISPLAY_LATCH_START_TICK);
    }

    fn conn(raw: u64) -> ConnIncarnation {
        ConnIncarnation::from_u64(raw).unwrap()
    }

    fn byte_entry(index: u8, value: i8) -> DataEntry {
        DataEntry {
            index,
            serializer: 0,
            value: Value::Byte(value),
        }
    }

    fn inputs(id: i32, position: [f64; 3], data: Vec<DataEntry>) -> Arc<PairingInputs> {
        Arc::new(PairingInputs {
            add: AddEntity {
                id,
                uuid: id as u128,
                kind: 100,
                position,
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            },
            data: PairingSnapshot::new(data),
            attributes: Vec::new(),
            equipment: SmallVec::new(),
            passengers: SmallVec::new(),
            vehicle: None,
            leash_holder: None,
            tracked: Arc::new(crate::lan::entity::Tracked {
                uuid: id as u128,
                kind: "minecraft:zombie".into(),
                holder: sunrise_mod_runtime::attachments::Holder::Entity(id as u32),
            }),
            general: None,
        })
    }

    fn row<P>(id: u32) -> TrackedRow<P> {
        TrackedRow::new(
            TrackKey::Entity(TrackTag { id }),
            SentState::default(),
            TrackClock::default(),
            Delivery::Trackers,
            PairingSnapshot::default(),
            0,
            crate::lan::entity::ServerEntity::fixture(u128::from(id)),
        )
    }

    struct Rig {
        order: TrackOrder<u64>,
        scope: ScopeSegment,
        undo: Vec<TrackerUndo<u64>>,
    }

    impl Rig {
        fn new() -> Self {
            Self {
                order: TrackOrder::new(),
                scope: ScopeSegment::new(),
                undo: Vec::new(),
            }
        }

        fn view(&mut self) -> TrackingView<'_, u64> {
            TrackingView::scoped(&mut self.order, &mut self.scope, &mut self.undo)
        }
    }

    fn pair_inputs(output: &TrackOutput) -> &Arc<PairingInputs> {
        match output {
            TrackOutput::Pair { inputs, .. } => inputs,
            other => panic!("expected a Pair, got {other:?}"),
        }
    }

    #[test]
    fn a_pair_delivers_admission_time_inputs_through_changes_crossings_and_removal() {
        let (first, mid, leaver) = (conn(1), conn(2), conn(3));
        let mut rig = Rig::new();
        let admitted = inputs(1, [1.0, 64.0, 1.0], vec![byte_entry(0, 0)]);
        let mut audience = Audience::single(first, ViewerCaps::SUNRISE);
        audience.push(leaver, ViewerCaps::VANILLA);
        rig.view().admit(row(1), audience.clone(), admitted.clone());
        assert_eq!(rig.order.get(1).unwrap().seen_by().to_audience(), audience);
        assert!(
            rig.view()
                .set_pairing(1, PairingSnapshot::new(vec![byte_entry(0, 9)]))
        );
        assert!(rig.view().set_last_section(1, 42));
        assert!(!rig.view().set_last_section(1, 42));
        let at_move = inputs(1, [5.0, 64.0, 5.0], vec![byte_entry(0, 9)]);
        assert!(
            rig.view()
                .add_viewer(1, mid, ViewerCaps::SUNRISE, at_move.clone())
        );
        assert!(
            !rig.view()
                .add_viewer(1, mid, ViewerCaps::SUNRISE, at_move.clone())
        );
        assert!(rig.view().remove_viewer(1, leaver));
        assert!(rig.view().retire(1));
        assert!(!rig.view().retire(1));
        assert!(rig.order.is_empty());
        let out = rig.scope.outputs();
        assert_eq!(out.len(), 4);
        assert!(Arc::ptr_eq(pair_inputs(&out[0]), &admitted));
        assert_eq!(pair_inputs(&out[0]).add.position, [1.0, 64.0, 1.0]);
        assert_eq!(pair_inputs(&out[0]).data.as_slice(), [byte_entry(0, 0)]);
        assert_eq!(out[0].audience(), &audience);
        assert!(Arc::ptr_eq(pair_inputs(&out[1]), &at_move));
        assert_eq!(
            out[1].audience(),
            &Audience::single(mid, ViewerCaps::SUNRISE)
        );
        assert_eq!(
            out[2],
            TrackOutput::Unpair {
                id: 1,
                to: Audience::single(leaver, ViewerCaps::VANILLA)
            }
        );
        let TrackOutput::Unpair { id: 1, to } = &out[3] else {
            panic!("the last output unpairs")
        };
        assert_eq!(to.iter().map(|&(c, _)| c).collect::<Vec<_>>(), [first, mid]);
    }

    #[test]
    fn admit_is_the_single_audience_input_for_the_row_the_pair_and_the_retirement() {
        let (a, b) = (conn(1), conn(2));
        let mut rig = Rig::new();
        let mut audience = Audience::single(a, ViewerCaps::SUNRISE);
        audience.push(b, ViewerCaps::VANILLA);
        rig.view()
            .admit(row(5), audience.clone(), inputs(5, [0.0; 3], Vec::new()));
        let seen = rig.order.get(5).unwrap().seen_by();
        assert_eq!(seen.len(), 2);
        assert!(seen.contains(a) && seen.contains(b));
        assert_eq!(seen.to_audience(), audience);
        assert_eq!(rig.scope.outputs()[0].audience(), &audience);
        assert!(rig.view().retire(5));
        assert_eq!(
            rig.scope.outputs()[1],
            TrackOutput::Unpair {
                id: 5,
                to: audience
            }
        );

        let mut dup = Audience::single(a, ViewerCaps::VANILLA);
        dup.push(a, ViewerCaps::SUNRISE);
        rig.view()
            .admit(row(6), dup, inputs(6, [0.0; 3], Vec::new()));
        assert_eq!(rig.order.get(6).unwrap().seen_by().len(), 1);
        assert_eq!(
            rig.scope.outputs()[2].audience(),
            &Audience::single(a, ViewerCaps::VANILLA)
        );

        let before = rig.scope.len();
        rig.view()
            .admit(row(7), Audience::new(), inputs(7, [0.0; 3], Vec::new()));
        assert!(rig.order.get(7).unwrap().seen_by().is_empty());
        assert!(rig.view().retire(7));
        assert_eq!(rig.scope.len(), before);
    }

    #[test]
    fn a_same_tick_pair_then_unpair_leaves_both_outputs_in_order() {
        let first = conn(1);
        let mut rig = Rig::new();
        rig.view().admit(
            row(7),
            Audience::single(first, ViewerCaps::VANILLA),
            inputs(7, [0.0; 3], Vec::new()),
        );
        assert!(rig.view().retire(7));
        let out = rig.scope.outputs();
        assert!(matches!(out[0], TrackOutput::Pair { id: 7, .. }));
        assert_eq!(
            out[1],
            TrackOutput::Unpair {
                id: 7,
                to: Audience::single(first, ViewerCaps::VANILLA)
            }
        );
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn a_broadcast_before_and_after_a_pair_has_a_different_audience() {
        let (first, second) = (conn(1), conn(2));
        let mut rig = Rig::new();
        let motion = || {
            Clientbound::SetEntityMotion(SetEntityMotion {
                id: 3,
                velocity: [0.0; 3],
            })
        };
        rig.view().admit(
            row(3),
            Audience::single(first, ViewerCaps::VANILLA),
            inputs(3, [0.0; 3], Vec::new()),
        );
        let before = rig.order.get(3).unwrap().seen_by().to_audience();
        rig.view().emit(TrackOutput::Broadcast {
            id: 3,
            to: before.clone(),
            packet: motion(),
        });
        assert!(rig.view().add_viewer(
            3,
            second,
            ViewerCaps::VANILLA,
            inputs(3, [0.0; 3], Vec::new())
        ));
        let after = rig.order.get(3).unwrap().seen_by().to_audience();
        rig.view().emit(TrackOutput::Broadcast {
            id: 3,
            to: after.clone(),
            packet: motion(),
        });
        let lens: Vec<usize> = rig
            .scope
            .outputs()
            .iter()
            .map(|o| o.audience().len())
            .collect();
        assert_eq!(lens, [1, 1, 1, 2]);
        assert_ne!(before, after);
    }

    #[test]
    fn a_replaced_connection_incarnation_is_never_in_the_final_audience() {
        let (old, new) = (conn(4), conn(5));
        assert!(ConnIncarnation::from_u64(0).is_none());
        assert_ne!(old, new);
        let mut rig = Rig::new();
        rig.view().admit(
            row(2),
            Audience::single(old, ViewerCaps::SUNRISE),
            inputs(2, [0.0; 3], Vec::new()),
        );
        assert!(rig.view().remove_viewer(2, old));
        assert!(rig.view().add_viewer(
            2,
            new,
            ViewerCaps::SUNRISE,
            inputs(2, [0.0; 3], Vec::new())
        ));
        assert!(!rig.order.get(2).unwrap().seen_by().contains(old));
        assert!(rig.view().retire(2));
        let out = rig.scope.outputs();
        assert_eq!(out.len(), 4);
        assert_eq!(
            out[1],
            TrackOutput::Unpair {
                id: 2,
                to: Audience::single(old, ViewerCaps::SUNRISE)
            }
        );
        assert_eq!(
            out[3],
            TrackOutput::Unpair {
                id: 2,
                to: Audience::single(new, ViewerCaps::SUNRISE)
            }
        );
    }

    fn filled_in(mut order: TrackOrder<u64>, count: u32) -> TrackOrder<u64> {
        let mut stream = Vec::new();
        let mut view = TrackingView::unscoped(&mut order, &mut stream);
        for id in 1..=count {
            view.admit(
                row(id),
                Audience::new(),
                inputs(id as i32, [0.0; 3], Vec::new()),
            );
        }
        order
    }

    #[test]
    fn an_aborted_admission_restores_the_arrays_across_a_grow() {
        for (start, grow_at, grown) in [(16, 12, 32), (32, 24, 64)] {
            let order = if start == 16 {
                TrackOrder::with_expected(8, 0.75)
            } else {
                TrackOrder::new()
            };
            let mut order = filled_in(order, grow_at);
            let before = order.clone();
            assert_eq!(order.map().table_len(), start);
            let (mut scope, mut undo) = (ScopeSegment::new(), Vec::new());
            TrackingView::scoped(&mut order, &mut scope, &mut undo).admit(
                row(grow_at + 1),
                Audience::single(conn(1), ViewerCaps::VANILLA),
                inputs(grow_at as i32 + 1, [0.0; 3], Vec::new()),
            );
            assert_eq!((order.map().table_len(), scope.len()), (grown, 1));
            order.unwind(&mut undo, 0);
            scope.truncate(0);
            assert_eq!(order, before);
            assert_eq!(order.map().table_len(), start);
            assert!(scope.is_empty() && undo.is_empty());
        }
    }

    #[test]
    fn an_aborted_retirement_restores_the_arrays_across_a_shrink() {
        let mut order = filled_in(TrackOrder::new(), 49);
        assert_eq!(order.map().table_len(), 128);
        let mut stream = Vec::new();
        for id in 1..=25 {
            assert!(TrackingView::unscoped(&mut order, &mut stream).retire(id));
        }
        assert_eq!((order.len(), order.map().table_len()), (24, 128));
        let before = order.clone();
        let (mut scope, mut undo) = (ScopeSegment::new(), Vec::new());
        assert!(TrackingView::scoped(&mut order, &mut scope, &mut undo).retire(26));
        assert_eq!((order.len(), order.map().table_len()), (23, 64));
        order.unwind(&mut undo, 0);
        assert_eq!(order, before);
        assert_eq!(order.map().table_len(), 128);
    }

    #[test]
    fn an_aborted_viewer_change_restores_the_viewer_set_and_pairing() {
        let (a, b) = (conn(1), conn(2));
        let mut order = TrackOrder::<u64>::new();
        let mut stream = Vec::new();
        TrackingView::unscoped(&mut order, &mut stream).admit(
            row(1),
            Audience::single(a, ViewerCaps::SUNRISE),
            inputs(1, [0.0; 3], Vec::new()),
        );
        let before = order.clone();
        let (mut scope, mut undo) = (ScopeSegment::new(), Vec::new());
        {
            let mut view = TrackingView::scoped(&mut order, &mut scope, &mut undo);
            assert!(view.add_viewer(1, b, ViewerCaps::VANILLA, inputs(1, [0.0; 3], Vec::new())));
            assert!(view.remove_viewer(1, a));
            assert!(view.set_pairing(1, PairingSnapshot::new(vec![byte_entry(0, 1)])));
            assert!(view.set_last_section(1, 5));
            assert!(view.set_delivery(1, Delivery::TrackersAndSelf(b)));
            assert!(view.set_clock(
                1,
                TrackClock {
                    tick_count: 9,
                    ..TrackClock::default()
                }
            ));
            assert!(!view.set_last_section(99, 1));
        }
        assert_ne!(order, before);
        order.unwind(&mut undo, 0);
        assert_eq!(order, before);
    }

    fn mod_particle() -> Particle {
        Particle {
            id: -1,
            data: Some(ParticleData::Mod {
                name: "mod:spark".into(),
                options: Vec::new(),
            }),
        }
    }

    fn vanilla_particle() -> Particle {
        Particle { id: 5, data: None }
    }

    fn particle_entries() -> Vec<DataEntry> {
        vec![
            byte_entry(0, 1),
            DataEntry {
                index: 10,
                serializer: 16,
                value: Value::Particle(mod_particle()),
            },
            DataEntry {
                index: 11,
                serializer: 17,
                value: Value::Particles(Particles::from(vec![vanilla_particle(), mod_particle()])),
            },
        ]
    }

    #[test]
    fn a_sunrise_only_particle_splits_a_mixed_audience_into_two_projections() {
        let entries = particle_entries();
        assert!(data_needs_split(&entries));
        let vanilla = project_data_entries(&entries, ViewerCaps::VANILLA);
        assert_eq!(
            vanilla
                .iter()
                .map(|(index, _, _)| *index)
                .collect::<Vec<_>>(),
            [0, 11]
        );
        assert_eq!(
            vanilla[1].2,
            Value::Particles(Particles::from(vec![vanilla_particle()]))
        );
        let sunrise = project_data_entries(&entries, ViewerCaps::SUNRISE);
        assert_eq!(
            sunrise,
            entries.iter().map(DataEntry::to_wire).collect::<Vec<_>>()
        );
        let mut mixed = Audience::single(conn(1), ViewerCaps::SUNRISE);
        mixed.push(conn(2), ViewerCaps::VANILLA);
        assert!(mixed.has_mixed_caps());
        assert_eq!(
            mixed
                .iter()
                .map(|&(_, caps)| caps)
                .collect::<HashSet<_>>()
                .len(),
            2
        );
        let pair = TrackOutput::Pair {
            id: 1,
            to: mixed.clone(),
            inputs: inputs(1, [0.0; 3], entries.clone()),
        };
        let dirty = TrackOutput::DirtyData {
            id: 1,
            to: mixed,
            entries,
        };
        assert!(pair.needs_capability_split() && dirty.needs_capability_split());
    }

    #[test]
    fn without_a_sunrise_only_particle_one_encode_serves_every_viewer() {
        let entries = vec![
            byte_entry(0, 1),
            DataEntry {
                index: 11,
                serializer: 17,
                value: Value::Particles(Particles::from(vec![vanilla_particle()])),
            },
        ];
        assert!(!data_needs_split(&entries));
        assert_eq!(
            project_data_entries(&entries, ViewerCaps::VANILLA),
            project_data_entries(&entries, ViewerCaps::SUNRISE)
        );
        let mut mixed = Audience::single(conn(1), ViewerCaps::SUNRISE);
        mixed.push(conn(2), ViewerCaps::VANILLA);
        let pair = TrackOutput::Pair {
            id: 1,
            to: mixed,
            inputs: inputs(1, [0.0; 3], entries),
        };
        assert!(!pair.needs_capability_split());
    }

    fn admitted_harness(viewer: ConnIncarnation) -> Harness {
        let mut h = Harness::new();
        h.store.at_rest_tracking().expect("at rest").admit(
            row(1),
            Audience::single(viewer, ViewerCaps::VANILLA),
            inputs(1, [0.0; 3], vec![byte_entry(0, 1)]),
        );
        assert!(matches!(
            h.store.tracker_stream(),
            [TrackOutput::Pair { id: 1, .. }]
        ));
        assert_eq!(h.store.drain_tracker_stream().count(), 1);
        h
    }

    fn attribute() -> AttributeSnapshot {
        AttributeSnapshot {
            attribute: 3,
            base: 20.0,
            modifiers: Vec::new(),
        }
    }

    #[test]
    fn an_attribute_only_change_sends_attributes_and_no_entity_data() {
        let viewer = conn(1);
        let mut h = admitted_harness(viewer);
        let snapshot = attribute();
        let clean_before = h.store.tracker().get(1).unwrap().pairing.clone();
        let to = Audience::single(viewer, ViewerCaps::VANILLA);

        let sent = h
            .store
            .at_rest_tracking()
            .expect("at rest")
            .send_dirty_entity_data(
                1,
                None,
                DirtyBatch {
                    data: Vec::new(),
                    attributes: vec![snapshot.clone()],
                },
                |_entries| unreachable!("no entity data is dirty"),
            );
        assert!(sent);
        let out: Vec<TrackOutput> = h.store.drain_tracker_stream().collect();
        assert_eq!(out.len(), 1);
        assert!(
            matches!(&out[0], TrackOutput::DirtyAttributes { id: 1, to: audience, attributes }
                if *audience == to && *attributes == [snapshot.clone()])
        );
        assert!(!out[0].needs_capability_split());
        assert_eq!(h.store.tracker().get(1).unwrap().pairing, clean_before);

        assert!(
            !h.store
                .at_rest_tracking()
                .expect("at rest")
                .send_dirty_entity_data(
                    99,
                    None,
                    DirtyBatch {
                        data: Vec::new(),
                        attributes: vec![snapshot.clone()],
                    },
                    |_| {},
                )
        );
        assert!(h.store.tracker_stream().is_empty());

        assert!(
            h.store
                .at_rest_tracking()
                .expect("at rest")
                .send_dirty_entity_data(
                    1,
                    None,
                    DirtyBatch {
                        data: vec![byte_entry(0, 2)],
                        attributes: vec![snapshot.clone()],
                    },
                    |entries| entries.push(byte_entry(0, 2)),
                )
        );
        let out: Vec<TrackOutput> = h.store.drain_tracker_stream().collect();
        assert!(matches!(
            out.as_slice(),
            [
                TrackOutput::DirtyData { .. },
                TrackOutput::DirtyAttributes { .. }
            ]
        ));
        assert_eq!(
            h.store.tracker().get(1).unwrap().pairing.as_slice(),
            [byte_entry(0, 2)]
        );
    }

    #[test]
    fn a_scoped_attribute_send_reaches_the_stream_only_when_the_scope_commits() {
        let viewer = conn(1);
        let mut h = admitted_harness(viewer);
        let snapshot = attribute();
        {
            let mut edit = h.scoped();
            assert!(edit.tracking().send_dirty_entity_data(
                1,
                None,
                DirtyBatch {
                    data: Vec::new(),
                    attributes: vec![snapshot.clone()],
                },
                |_entries| unreachable!("no entity data is dirty"),
            ));
        }
        assert!(h.store.tracker_stream().is_empty());

        {
            let mut edit = h.scoped();
            assert!(edit.tracking().send_dirty_entity_data(
                1,
                None,
                DirtyBatch {
                    data: Vec::new(),
                    attributes: vec![snapshot.clone()],
                },
                |_entries| unreachable!("no entity data is dirty"),
            ));
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
        }
        let out: Vec<TrackOutput> = h.store.drain_tracker_stream().collect();
        assert!(matches!(
            out.as_slice(),
            [TrackOutput::DirtyAttributes { id: 1, attributes, .. }] if *attributes == [snapshot]
        ));
    }

    #[test]
    fn a_pairing_snapshot_in_flight_is_not_edited_by_the_next_refresh() {
        let mut current = PairingSnapshot::new(vec![byte_entry(0, 1)]);
        let in_flight = current.clone();
        current.refresh(|entries| entries.push(byte_entry(0, 2)));
        assert_eq!(in_flight.as_slice(), [byte_entry(0, 1)]);
        assert_eq!(current.as_slice(), [byte_entry(0, 2)]);
        current.refresh(|entries| entries.push(byte_entry(1, 3)));
        assert_eq!(current.as_slice(), [byte_entry(1, 3)]);
        assert_eq!(in_flight.as_slice(), [byte_entry(0, 1)]);
    }

    fn mix(key: u32) -> usize {
        let h = key.wrapping_mul(0x9E37_79B9);
        (h ^ (h >> 16)) as usize
    }

    // Recorded JVM fastutil 8.5.18 Int2ObjectOpenHashMap.int2ObjectEntrySet().fastIterator() key sequences.
    const FASTUTIL_DEFAULT_AT_24_BEFORE_GROW: &[u32] = &[
        2, 6, 4, 15, 14, 12, 13, 8, 9, 11, 10, 1, 3, 24, 7, 23, 5, 16, 17, 19, 18, 22, 21, 20,
    ];
    const FASTUTIL_DEFAULT_AT_25_AFTER_GROW: &[u32] = &[
        25, 4, 12, 13, 8, 9, 24, 18, 16, 17, 19, 23, 20, 22, 21, 2, 6, 15, 14, 11, 10, 1, 3, 7, 5,
    ];
    const FASTUTIL_DEFAULT_AFTER_MID_REMOVES: &[u32] = &[
        25, 4, 12, 13, 8, 9, 24, 16, 17, 18, 20, 22, 21, 2, 6, 15, 14, 10, 1, 5,
    ];
    const FASTUTIL_DEFAULT_AFTER_REINSERTS: &[u32] = &[
        29, 25, 4, 12, 13, 8, 9, 30, 28, 24, 26, 16, 17, 18, 20, 22, 21, 2, 27, 6, 15, 14, 10, 1, 5,
    ];
    const FASTUTIL_DEFAULT_AT_12_BEFORE_SHRINK: &[u32] =
        &[29, 25, 30, 28, 24, 26, 17, 18, 20, 22, 21, 27];
    const FASTUTIL_DEFAULT_AT_11_AFTER_SHRINK: &[u32] =
        &[29, 25, 27, 30, 28, 24, 26, 18, 21, 22, 20];
    const FASTUTIL_DEFAULT_AT_5_AT_FLOOR: &[u32] = &[29, 27, 30, 28, 26];

    const FASTUTIL_SMALL_AT_12_BEFORE_GROW: &[u32] = &[1, 3, 2, 7, 6, 4, 5, 12, 8, 9, 11, 10];
    const FASTUTIL_SMALL_AT_13_AFTER_GROW: &[u32] = &[2, 6, 4, 12, 13, 8, 9, 11, 10, 1, 3, 7, 5];
    const FASTUTIL_SMALL_AFTER_MID_REMOVES: &[u32] = &[6, 4, 12, 13, 8, 11, 10, 1, 3, 7];
    const FASTUTIL_SMALL_AFTER_REINSERTS: &[u32] = &[6, 4, 15, 14, 12, 13, 8, 11, 10, 1, 3, 7];
    const FASTUTIL_SMALL_AT_6_BEFORE_SHRINK: &[u32] = &[15, 14, 12, 13, 11, 10];
    const FASTUTIL_SMALL_AT_5_AFTER_SHRINK: &[u32] = &[15, 14, 12, 13, 11];

    fn sixteen_buckets() -> TrackerMap<u32> {
        TrackerMap::with_expected(8, 0.75)
    }

    fn map_in(mut map: TrackerMap<u32>, count: u32) -> TrackerMap<u32> {
        for key in 1..=count {
            assert_eq!(map.insert(key, key * 10), None);
        }
        map
    }

    #[test]
    fn the_tracker_map_grows_and_iterates_like_fastutil() {
        let mut map = map_in(TrackerMap::new(), 24);
        assert_eq!(map.table_len(), 32);
        assert_eq!(
            map.keys().collect::<Vec<_>>(),
            FASTUTIL_DEFAULT_AT_24_BEFORE_GROW
        );

        assert_eq!(map.insert(25, 250), None);
        assert_eq!(map.table_len(), 64);
        assert_eq!(
            map.keys().collect::<Vec<_>>(),
            FASTUTIL_DEFAULT_AT_25_AFTER_GROW
        );

        for key in [3, 7, 11, 19, 23] {
            assert_eq!(map.remove(key), Some(key * 10));
        }
        assert_eq!(map.table_len(), 64);
        assert_eq!(
            map.keys().collect::<Vec<_>>(),
            FASTUTIL_DEFAULT_AFTER_MID_REMOVES
        );

        for key in 26..=30 {
            assert_eq!(map.insert(key, key * 10), None);
        }
        assert_eq!(map.table_len(), 64);
        assert_eq!(
            map.keys().collect::<Vec<_>>(),
            FASTUTIL_DEFAULT_AFTER_REINSERTS
        );
        assert_eq!(map.get(30), Some(&300));
        assert_eq!(map.insert(30, 1), Some(300));
        assert_eq!(map.insert(30, 300), Some(1));

        for key in [1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, 15, 16] {
            assert_eq!(map.remove(key), Some(key * 10));
        }
        assert_eq!(map.table_len(), 64);
        assert_eq!(
            map.keys().collect::<Vec<_>>(),
            FASTUTIL_DEFAULT_AT_12_BEFORE_SHRINK
        );

        assert_eq!(map.remove(17), Some(170));
        assert_eq!(map.table_len(), 32);
        assert_eq!(
            map.keys().collect::<Vec<_>>(),
            FASTUTIL_DEFAULT_AT_11_AFTER_SHRINK
        );

        for key in [18, 20, 21, 22, 24, 25] {
            assert_eq!(map.remove(key), Some(key * 10));
        }
        assert_eq!(map.table_len(), 32);
        assert_eq!(
            map.keys().collect::<Vec<_>>(),
            FASTUTIL_DEFAULT_AT_5_AT_FLOOR
        );

        let mut small = map_in(sixteen_buckets(), 12);
        assert_eq!(small.table_len(), 16);
        assert_eq!(
            small.keys().collect::<Vec<_>>(),
            FASTUTIL_SMALL_AT_12_BEFORE_GROW
        );

        assert_eq!(small.insert(13, 130), None);
        assert_eq!(small.table_len(), 32);
        assert_eq!(
            small.keys().collect::<Vec<_>>(),
            FASTUTIL_SMALL_AT_13_AFTER_GROW
        );

        for key in [2, 5, 9] {
            assert_eq!(small.remove(key), Some(key * 10));
        }
        assert_eq!(small.table_len(), 32);
        assert_eq!(
            small.keys().collect::<Vec<_>>(),
            FASTUTIL_SMALL_AFTER_MID_REMOVES
        );

        assert_eq!(small.insert(14, 140), None);
        assert_eq!(small.insert(15, 150), None);
        assert_eq!(small.table_len(), 32);
        assert_eq!(
            small.keys().collect::<Vec<_>>(),
            FASTUTIL_SMALL_AFTER_REINSERTS
        );

        for key in [1, 3, 4, 6, 7, 8] {
            assert_eq!(small.remove(key), Some(key * 10));
        }
        assert_eq!(small.table_len(), 32);
        assert_eq!(
            small.keys().collect::<Vec<_>>(),
            FASTUTIL_SMALL_AT_6_BEFORE_SHRINK
        );

        assert_eq!(small.remove(10), Some(100));
        assert_eq!(small.table_len(), 16);
        assert_eq!(
            small.keys().collect::<Vec<_>>(),
            FASTUTIL_SMALL_AT_5_AFTER_SHRINK
        );
    }

    #[test]
    fn the_default_map_starts_at_32_buckets_and_grows_at_the_25th_insert() {
        let map = TrackerMap::<u32>::new();
        assert_eq!(
            (map.table_len(), map.max_fill(), map.min_table_len()),
            (32, 24, 32)
        );
        let mut map = map_in(map, 24);
        assert_eq!(map.table_len(), 32);
        assert_eq!(map.insert(25, 250), None);
        assert_eq!((map.table_len(), map.max_fill()), (64, 48));

        let small = sixteen_buckets();
        assert_eq!(
            (small.table_len(), small.max_fill(), small.min_table_len()),
            (16, 12, 16)
        );
        assert_eq!(map_in(sixteen_buckets(), 12).table_len(), 16);
        assert_eq!(map_in(sixteen_buckets(), 13).table_len(), 32);
    }

    #[test]
    fn the_default_map_shrinks_from_64_back_to_its_32_bucket_floor_and_no_lower() {
        let mut map = map_in(TrackerMap::new(), 25);
        assert_eq!(map.table_len(), 64);
        for key in 1..=13 {
            assert_eq!(map.remove(key), Some(key * 10));
        }
        assert_eq!((map.len(), map.table_len()), (12, 64));
        assert_eq!(map.remove(14), Some(140));
        assert_eq!((map.len(), map.table_len()), (11, 32));
        for key in 15..=25 {
            map.remove(key);
        }
        assert_eq!((map.len(), map.table_len()), (0, 32));
    }

    fn assert_shrinks_to_floor(mut map: TrackerMap<u32>, floor: usize) {
        for key in 1..=25 {
            assert_eq!(map.remove(key), Some(key * 10));
        }
        assert_eq!((map.len(), map.table_len()), (24, 128));
        assert_eq!(map.remove(26), Some(260));
        assert_eq!((map.len(), map.table_len()), (23, 64));
        for key in 27..=38 {
            map.remove(key);
        }
        assert_eq!((map.len(), map.table_len()), (11, 32));
        for key in 39..=44 {
            map.remove(key);
        }
        assert_eq!((map.len(), map.table_len()), (5, floor));
        assert_eq!(map.remove(45), Some(450));
        assert_eq!(map.table_len(), floor);
        let mut left: Vec<u32> = map.keys().collect();
        left.sort_unstable();
        assert_eq!(left, [46, 47, 48, 49]);
        assert!(left.iter().all(|&k| map.get(k) == Some(&(k * 10))));
    }

    #[test]
    fn the_tracker_map_shrinks_at_a_quarter_of_the_fill_and_never_below_its_start() {
        assert_shrinks_to_floor(map_in(TrackerMap::new(), 49), 32);
        assert_shrinks_to_floor(map_in(sixteen_buckets(), 49), 16);
    }

    fn colliding(home: usize, count: usize) -> Vec<u32> {
        (1u32..)
            .filter(|&key| mix(key) & 15 == home)
            .take(count)
            .collect()
    }

    #[test]
    fn a_removal_shifts_its_cluster_back_and_the_undo_returns_the_exact_slots() {
        let keys = colliding(3, 4);
        let mut map = sixteen_buckets();
        for &key in &keys {
            map.insert(key, key);
        }
        assert_eq!(&map.raw_keys()[3..7], keys.as_slice());
        assert_eq!(
            map.keys().collect::<Vec<_>>(),
            keys.iter().rev().copied().collect::<Vec<_>>()
        );
        let before = map.clone();
        let undo = map.remove_journaled(keys[0]).unwrap();
        assert!(matches!(&undo, TrackerMapUndo::Removed { shifts, .. } if !shifts.is_empty()));
        assert_eq!(&map.raw_keys()[3..7], [keys[1], keys[2], keys[3], 0]);
        assert_eq!(map.keys().collect::<Vec<_>>(), [keys[3], keys[2], keys[1]]);
        map.apply_undo(undo);
        assert_eq!(map, before);
    }

    #[test]
    fn journaled_inserts_and_removes_undo_across_grow_shrink_replace_and_null() {
        let mut map = map_in(sixteen_buckets(), 12);
        let before = map.clone();
        let undo = map.insert_journaled(13, 130);
        assert!(matches!(undo, TrackerMapUndo::InsertedWithGrow { .. }));
        assert_eq!(map.table_len(), 32);
        map.apply_undo(undo);
        assert_eq!(map, before);
        let undo = map.insert_journaled(5, 999);
        assert_eq!(undo.replaced_value(), Some(&50));
        map.apply_undo(undo);
        assert_eq!(map, before);
        assert_eq!(map.remove_journaled(500), None);

        let mut default = map_in(TrackerMap::new(), 24);
        let default_before = default.clone();
        let undo = default.insert_journaled(25, 250);
        assert!(matches!(undo, TrackerMapUndo::InsertedWithGrow { .. }));
        assert_eq!(default.table_len(), 64);
        default.apply_undo(undo);
        assert_eq!(default, default_before);
        assert_eq!(default.table_len(), 32);

        let mut small = map_in(TrackerMap::new(), 3);
        let small_before = small.clone();
        let undo = small.insert_journaled(0, 7);
        assert!(matches!(undo, TrackerMapUndo::Inserted { key: 0, .. }));
        let null_held = small.clone();
        let removed = small.remove_journaled(0).unwrap();
        assert!(matches!(removed, TrackerMapUndo::RemovedNull { value: 7 }));
        small.apply_undo(removed);
        assert_eq!(small, null_held);
        small.apply_undo(undo);
        assert_eq!(small, small_before);

        let mut big = map_in(TrackerMap::new(), 49);
        for key in 1..=25 {
            big.remove(key);
        }
        let snapshot = big.clone();
        let undo = big.remove_journaled(30).unwrap();
        assert!(matches!(undo, TrackerMapUndo::RemovedWithShrink { .. }));
        assert_eq!(undo.removed_value(), Some(&300));
        assert_eq!(big.table_len(), 64);
        big.apply_undo(undo);
        assert_eq!(big, snapshot);
        assert_eq!(big.table_len(), 128);
    }

    #[test]
    fn a_tracker_row_for_a_player_body_keys_the_store_tracker() {
        let viewer = conn(1);
        let h = admitted_harness(viewer);
        let tracked: &TrackedRow<PlayerBody> = h.store.tracker().get(1).expect("admitted row");
        assert!(tracked.seen_by().contains(viewer));
        assert_eq!(tracked.key.id(), 1);
    }

    #[test]
    fn abort_restores_whole_aux_and_stream() {
        let viewer = conn(1);
        let mut order: TrackOrder<u64> = TrackOrder::new();
        let mut stream = Vec::new();
        {
            let mut view = TrackingView::unscoped(&mut order, &mut stream);
            view.admit(
                row(1),
                Audience::single(viewer, ViewerCaps::SUNRISE),
                inputs(1, [0.0; 3], vec![byte_entry(0, 1)]),
            );
            view.admit(
                row(2),
                Audience::single(viewer, ViewerCaps::VANILLA),
                inputs(2, [1.0, 64.0, 1.0], Vec::new()),
            );
        }
        stream.clear();
        let before = order.clone();
        let before_stream = stream.clone();
        let (mut scope, mut undo) = (ScopeSegment::new(), Vec::new());
        {
            let mut view = TrackingView::scoped(&mut order, &mut scope, &mut undo);
            assert!(
                view.change_row(1, |r| {
                    r.aux.set_leash_for_test(Some(42));
                    r.clock.tick_count = 17;
                    r.clock.update_interval = 3;
                    r.pairing = PairingSnapshot::new(vec![byte_entry(0, 9)]);
                    r.last_sent.yaw = -12;
                })
                .is_some()
            );
            view.emit(TrackOutput::Link {
                source: 1,
                dest: 42,
                to: Audience::single(viewer, ViewerCaps::SUNRISE),
            });
            assert!(view.retire(2));
        }
        assert_eq!(order.get(1).unwrap().aux.leash_for_test(), Some(42));
        assert_eq!(order.get(1).unwrap().clock.tick_count, 17);
        assert_eq!(order.get(1).unwrap().pairing.as_slice(), [byte_entry(0, 9)]);
        assert!(!order.contains(2));
        assert_eq!(scope.len(), 2);
        order.unwind(&mut undo, 0);
        scope.truncate(0);
        assert_eq!(order, before);
        assert_eq!(order.get(1).unwrap().aux.leash_for_test(), None);
        assert_eq!(order.get(1).unwrap().clock, TrackClock::default());
        assert!(order.get(1).unwrap().pairing.is_empty());
        assert!(order.contains(2));
        assert!(scope.is_empty());
        assert_eq!(stream, before_stream);
        assert!(order.drain_retired().next().is_none());
    }

    #[test]
    fn transient_seed_matches_prior_slot_sequence() {
        let mut prior: TrackOrder<PlayerBody> = TrackOrder::new();
        let mut stream = Vec::new();
        {
            let mut view = TrackingView::unscoped(&mut prior, &mut stream);
            for id in 1..=25u32 {
                view.admit(
                    row(id),
                    Audience::new(),
                    inputs(id as i32, [0.0; 3], Vec::new()),
                );
            }
            for id in [3, 7, 11, 19, 23] {
                assert!(view.retire(id));
            }
            for id in 26..=30u32 {
                view.admit(
                    row(id),
                    Audience::new(),
                    inputs(id as i32, [0.0; 3], Vec::new()),
                );
            }
            for id in [1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, 15, 16, 17] {
                assert!(view.retire(id));
            }
        }
        assert_eq!(prior.map().table_len(), 32);
        let prior_seq: Vec<u32> = prior.iter().map(|(id, _)| id).collect();
        assert_eq!(prior_seq, FASTUTIL_DEFAULT_AT_11_AFTER_SHRINK);
        let excluded = 27u32;
        let mutated = 25u32;
        prior
            .get_mut(excluded)
            .unwrap()
            .aux
            .set_leash_for_test(Some(77));
        let mut transient: TrackOrder<PlayerBody> = TrackOrder::new();
        let mut perm = Vec::new();
        crate::lan::entity::seed_transient_order(
            &prior,
            &mut transient,
            false,
            |id| {
                (id != excluded).then_some((TrackKey::Entity(TrackTag { id }), Delivery::Trackers))
            },
            |_| Audience::new(),
            &mut perm,
        );
        let expected_perm: Vec<u32> = prior_seq
            .iter()
            .copied()
            .filter(|&id| id != excluded)
            .collect();
        assert_eq!(perm, expected_perm);
        let mut sorted = perm.clone();
        sorted.sort_unstable();
        assert_ne!(perm, sorted);
        transient
            .get_mut(mutated)
            .unwrap()
            .aux
            .set_leash_for_test(Some(99));
        transient.get_mut(mutated).unwrap().clock.tick_count = 13;
        crate::lan::entity::write_back_transient_order(&mut prior, &mut transient, &perm);
        assert_eq!(prior.get(mutated).unwrap().aux.leash_for_test(), Some(99));
        assert_eq!(prior.get(mutated).unwrap().clock.tick_count, 13);
        assert_eq!(prior.get(excluded).unwrap().aux.leash_for_test(), Some(77));
        let after_seq: Vec<u32> = prior.iter().map(|(id, _)| id).collect();
        assert_eq!(after_seq, prior_seq);
    }
}
