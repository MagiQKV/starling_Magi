//! P2 mutation, store, barrier and tag-reload proofs; P7 synced transactional scope and drop-rollback proofs.
#[cfg(test)]
mod tests {
    use std::mem::{align_of, offset_of, size_of};
    use std::num::NonZeroU32;
    use std::sync::Arc;

    use mod_api::__private::entity_types as vt;
    use mod_api::{EntityId, EntityTypeKey};
    use smallvec::SmallVec;
    use sunrise_core::LevelKey;
    use sunrise_core::geometry::{Aabb, Vec3};
    use sunrise_core::java_hash_map::JavaKey;
    use sunrise_core::nbt::{JavaString, Tag};
    use sunrise_protocol::entity_data::Value;
    use sunrise_protocol::packets::play::AddEntity;
    use sunrise_world::entity_move::MoverType;

    use crate::lan::PlayerKey;
    use crate::lan::player_record::{BodyGuard, PlayerBody};
    use crate::lan::track::{
        Audience, ConnIncarnation, Delivery, PairingInputs, PairingSnapshot, SentState, TrackClock,
        TrackKey, TrackOutput, TrackTag, TrackedRow, ViewerCaps,
    };
    use crate::store::barrier::BarrierActive;
    use crate::store::base::{
        BASE_SLOT_AIR_SUPPLY, BASE_SLOT_CUSTOM_NAME, BASE_SLOT_CUSTOM_NAME_VISIBLE,
        BASE_SLOT_NO_GRAVITY, BASE_SLOT_POSE, BASE_SLOT_SILENT, BASE_SLOT_TICKS_FROZEN, BaseFlags,
        DEFAULT_MAX_AIR, EntityBase, EntityPose, RemovalReason, SYNCED_BIT_CUSTOM_NAME_VISIBLE,
        SYNCED_BIT_NO_GRAVITY, SYNCED_BIT_SILENT, SyncedBase,
    };
    use crate::store::classes_generated::{
        EnderDragonC, EntityC, ItemEntityC, LivingEntityC, MobC, PlayerC,
    };
    use crate::store::cold::ColdBase;
    use crate::store::entity_store::{
        EntityStore, FamilyBody, Notice, PlayerBodyError, PlayerSyncedBody, RuntimeBits,
        ServerEdit, SyncBits,
    };
    use crate::store::journal::{CommitOutcome, DerivedUndo, Inverse};
    use crate::store::key::EntityKey;
    use crate::store::level_lifetime::{CloseRefused, LevelLives, LevelPin, LevelRegistryPin};
    use crate::store::move_gate::{MoveGate, MoveOutcome};
    use crate::store::occupant::ServerOccupant;
    use crate::store::owner::{
        DirectoryEntry, PartAlias, ServerClash, ServerDirectory, ServerTarget,
    };
    use crate::store::query::{AnyKind, QueryControl, QueryHit, QueryRoute, visit_store};
    use crate::store::riding::{RideRules, RideState, RidingGraph};
    use crate::store::riding_authority::Side;
    use crate::store::section_index::{SectionSeat, section_for_position};
    use crate::store::synced::identity::{CanonicalId, IdentityAssign, SlotIdentity};
    use crate::store::synced::receive::{SyncedPackSource, WireSyncedEntry, pack_dirty};
    use crate::store::synced::types::{
        Changed, SlotComponent, SlotItemStack, SlotPose, SyncedHeader,
    };
    use crate::store::synced::write::{SyncedHost, SyncedSnapshotValue};
    use crate::store::tags::TagSet;

    type Occ = ServerOccupant;
    type Store = EntityStore<Occ>;
    type Offsets = Vec<(Occ, Option<SectionSeat>, Option<u32>)>;

    fn eid(raw: u32) -> EntityId {
        EntityId::new(raw).expect("nonzero entity id")
    }

    fn occ(key: EntityKey) -> Occ {
        ServerOccupant::Entity(key)
    }

    fn js(text: &str) -> JavaString {
        JavaString::from(text)
    }

    fn body_of(id: u32, kind: EntityTypeKey, pos: Vec3) -> EntityBase {
        EntityBase::new(eid(id), kind, [0, 0, 0, id as i32], pos, DEFAULT_MAX_AIR)
    }

    fn body(id: u32, uuid: i32, pos: Vec3) -> EntityBase {
        EntityBase::new(
            eid(id),
            vt::PUFFERFISH,
            [0, 0, 0, uuid],
            pos,
            DEFAULT_MAX_AIR,
        )
    }

    fn bounds_at(pos: Vec3) -> Aabb {
        Aabb::new(pos, pos.add_vector(Vec3::new(0.7, 0.7, 0.7)))
    }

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

        fn spawn_at(&mut self, id: u32, pos: Vec3, ticking: bool) -> EntityKey {
            self.direct()
                .spawn(
                    body(id, id as i32, pos),
                    ColdBase::new(),
                    bounds_at(pos),
                    ticking,
                )
                .expect("spawn")
        }

        fn spawn_kind(&mut self, id: u32, kind: EntityTypeKey, pos: Vec3) -> EntityKey {
            self.direct()
                .spawn(
                    body_of(id, kind, pos),
                    ColdBase::new(),
                    bounds_at(pos),
                    false,
                )
                .expect("spawn")
        }
    }

    fn open_store() -> (LevelLives, Store) {
        let mut lives = LevelLives::default();
        let lifetime = lives.open(LevelKey::OVERWORLD);
        (lives, Store::new(lifetime))
    }

    fn order(store: &Store, section: u64) -> Vec<Occ> {
        store.sections().iter_section(section).collect()
    }

    fn walk_all(store: &mut Store) -> Vec<Occ> {
        let mut walk = store.begin_tick_walk();
        let mut seen = Vec::new();
        while let Some(o) = store.next_tick_occupant(&mut walk) {
            seen.push(o);
        }
        store.end_tick_walk(walk);
        seen
    }

    fn offsets(store: &Store, keys: &[EntityKey]) -> Offsets {
        keys.iter()
            .map(|&k| {
                (
                    occ(k),
                    store.section_of(occ(k)),
                    store.tick_list().index_of(occ(k)),
                )
            })
            .collect()
    }

    fn synced_of(store: &Store, key: EntityKey) -> SyncedBase {
        *store.base(key).expect("live base").synced()
    }

    fn write_int_in(edit: &mut ServerEdit<'_>, key: EntityKey, slot: u8, value: i32) -> bool {
        let mut synced = edit.synced(occ(key)).expect("live entity");
        let mut view = synced.view::<EntityC>().expect("entity class");
        let changed = match slot {
            BASE_SLOT_AIR_SUPPLY => view.set(EntityC::DATA_AIR_SUPPLY_ID, value),
            BASE_SLOT_TICKS_FROZEN => view.set(EntityC::DATA_TICKS_FROZEN, value),
            other => panic!("not an int slot: {other}"),
        };
        changed == Changed::Changed
    }

    fn write_pose_in(edit: &mut ServerEdit<'_>, key: EntityKey, pose: EntityPose) -> Changed {
        let mut synced = edit.synced(occ(key)).expect("live entity");
        let mut view = synced.view::<EntityC>().expect("entity class");
        view.set(EntityC::DATA_POSE, SlotPose(pose.id()))
    }

    fn write_custom_name_in(
        edit: &mut ServerEdit<'_>,
        key: EntityKey,
        name: Option<&str>,
    ) -> Changed {
        let next = name.map(|n| SlotComponent(Tag::String(js(n))));
        let mut synced = edit.synced(occ(key)).expect("live entity");
        let mut view = synced.view::<EntityC>().expect("entity class");
        view.set(EntityC::DATA_CUSTOM_NAME, next)
    }

    fn set_air_of(edit: &mut ServerEdit<'_>, at: Occ, value: i32) -> Changed {
        let mut synced = edit.synced(at).expect("registered occupant");
        let mut view = synced.view::<EntityC>().expect("entity class");
        view.set(EntityC::DATA_AIR_SUPPLY_ID, value)
    }

    struct BaseSource<'a>(&'a SyncedBase);

    impl SyncedPackSource for BaseSource<'_> {
        fn entry(&self, index: u8) -> Option<WireSyncedEntry> {
            match index {
                BASE_SLOT_AIR_SUPPLY => Some(WireSyncedEntry::of(index, 1, &self.0.air)),
                BASE_SLOT_POSE => Some(WireSyncedEntry::of(index, 20, &SlotPose(self.0.pose.id()))),
                BASE_SLOT_TICKS_FROZEN => Some(WireSyncedEntry::of(index, 1, &self.0.ticks_frozen)),
                _ => None,
            }
        }

        fn is_default(&self, _index: u8) -> Option<bool> {
            None
        }
    }

    fn sent(base: &SyncedBase) -> Vec<WireSyncedEntry> {
        let mut out = Vec::new();
        pack_dirty(
            base.dirty,
            SyncedHeader::default(),
            &BaseSource(base),
            &mut out,
        );
        out
    }

    struct OpenRules;

    impl RideRules<Occ> for OpenRules {
        fn side(&self) -> Side {
            Side::Server
        }

        fn is_player(&self, o: Occ) -> bool {
            o.player().is_some()
        }

        fn same_level(&self, _rider: Occ, _vehicle: Occ) -> bool {
            true
        }

        fn accepts_passengers(&self, _vehicle: Occ) -> bool {
            true
        }

        fn can_ride(&self, _rider: Occ, _vehicle: Occ) -> bool {
            true
        }

        fn can_add_passenger(&self, _graph: &RidingGraph<Occ>, _vehicle: Occ, _rider: Occ) -> bool {
            true
        }
    }

    fn conn(raw: u64) -> ConnIncarnation {
        ConnIncarnation::from_u64(raw).expect("nonzero connection incarnation")
    }

    fn pair_inputs(id: u32) -> Arc<PairingInputs> {
        Arc::new(PairingInputs {
            add: AddEntity {
                id: id as i32,
                uuid: u128::from(id),
                kind: 100,
                position: [0.0; 3],
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            },
            data: PairingSnapshot::default(),
            attributes: Vec::new(),
            equipment: SmallVec::new(),
            passengers: SmallVec::new(),
            vehicle: None,
            leash_holder: None,
            tracked: Arc::new(crate::lan::entity::Tracked {
                uuid: u128::from(id),
                kind: "minecraft:zombie".into(),
                holder: sunrise_mod_runtime::attachments::Holder::Entity(id),
            }),
            general: None,
        })
    }

    fn track_row(id: u32) -> TrackedRow<PlayerBody> {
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

    struct World {
        lives: LevelLives,
        dir: ServerDirectory,
        store: Store,
        boat: EntityKey,
        rider: EntityKey,
        item: EntityKey,
    }

    fn world() -> World {
        let mut h = Harness::new();
        let pos = Vec3::new(1.0, 64.0, 1.0);
        let boat = h.spawn_kind(1, vt::OAK_BOAT, pos);
        let rider = h.spawn_kind(2, vt::ZOMBIE, pos);
        let item = h.spawn_kind(3, vt::ITEM, pos);
        {
            let mut edit = h.direct();
            edit.start_riding(occ(rider), occ(boat), false, &OpenRules)
                .expect("seated");
            assert!(edit.latch_jump(occ(boat), 50));
        }
        h.store.at_rest_tracking().expect("at rest").admit(
            track_row(1),
            Audience::single(conn(1), ViewerCaps::VANILLA),
            pair_inputs(1),
        );
        assert_eq!(h.store.drain_tracker_stream().count(), 1);
        World {
            lives: h.lives,
            dir: h.dir,
            store: h.store,
            boat,
            rider,
            item,
        }
    }

    fn latched() -> Option<RideState> {
        Some(RideState::new(Some(50)))
    }

    fn assert_unwound(lives: &LevelLives, store: &Store) {
        assert_eq!(lives.pins(store.instance()), Some(0));
        assert_eq!(store.barrier().journals(), 0);
        assert!(store.barrier().can_compact());
        assert!(store.level_at_rest().is_some());
        assert!(store.journal().is_empty());
        assert!(!store.journal().is_pinned());
        assert!(store.notices().staged().is_empty());
        assert!(store.departures().staged().is_empty());
        assert!(store.tracker_stream().is_empty());
    }

    fn spread(tag: &JavaString) -> u32 {
        let h = tag.java_hash() as u32;
        h ^ (h >> 16)
    }

    fn seed_tags() -> (Vec<JavaString>, JavaString, JavaString) {
        let mut early_high = None;
        let mut late_low = None;
        for i in 0u32.. {
            let tag = js(&format!("seed{i}"));
            let s = spread(&tag);
            if early_high.is_none() && (s >> 4) & 1 == 1 && s & 15 <= 3 {
                early_high = Some(tag);
            } else if late_low.is_none() && (s >> 4) & 1 == 0 && s & 15 >= 8 {
                late_low = Some(tag);
            }
            if early_high.is_some() && late_low.is_some() {
                break;
            }
        }
        let high = early_high.expect("a tag in a low bucket of the grown table");
        let low = late_low.expect("a tag in a high bucket of the small table");
        let mut all = vec![high.clone(), low.clone()];
        all.extend((0..10).map(|i| js(&format!("fill{i}"))));
        (all, high, low)
    }

    fn position_of(set: &TagSet, tag: &JavaString) -> usize {
        set.iter().position(|t| t == tag).expect("tag is a member")
    }

    fn tags_of(store: &Store, key: EntityKey) -> TagSet {
        store.cold(key).expect("cold row").tags().clone()
    }

    fn tag_order(store: &Store, key: EntityKey) -> Vec<String> {
        store
            .cold(key)
            .expect("cold row")
            .tags()
            .iter()
            .map(JavaString::to_string_lossy)
            .collect()
    }

    fn seeded_tag_store() -> (Harness, EntityKey, TagSet, JavaString, JavaString) {
        let (seed, high, low) = seed_tags();
        let mut h = Harness::new();
        let key = h.spawn_at(1, Vec3::new(1.0, 64.0, 1.0), false);
        {
            let mut edit = h.direct();
            for tag in &seed {
                assert!(edit.tags(occ(key)).expect("live body").add(tag.clone()));
            }
        }
        let pre = tags_of(&h.store, key);
        assert_eq!(pre.len(), 12);
        assert!(position_of(&pre, &high) < position_of(&pre, &low));
        let mut grown = pre.clone();
        assert!(grown.insert(js("extra")));
        assert!(position_of(&grown, &low) < position_of(&grown, &high));
        (h, key, pre, high, low)
    }

    fn assert_same_bucket_state(restored: &TagSet, pre: &TagSet) {
        assert_eq!(restored, pre);
        let mut a = restored.clone();
        let mut b = pre.clone();
        assert!(a.insert(js("probe")));
        assert!(b.insert(js("probe")));
        assert_eq!(a, b);
    }

    #[test]
    fn p2_layout_entity_base_is_128_and_synced_base_is_12() {
        assert_eq!(size_of::<EntityBase>(), 128);
        assert_eq!(align_of::<EntityBase>(), 8);
        assert_eq!(size_of::<SyncedBase>(), 12);
        assert_eq!(align_of::<SyncedBase>(), 4);
        assert_eq!(size_of::<EntityPose>(), 1);
        assert_eq!(size_of::<Option<RemovalReason>>(), 1);

        assert_eq!(offset_of!(EntityBase, id), 0);
        assert_eq!(offset_of!(EntityBase, kind), 4);
        assert_eq!(offset_of!(EntityBase, velocity), 40);
        assert_eq!(offset_of!(EntityBase, uuid), 64);
        assert_eq!(offset_of!(EntityBase, yaw), 80);
        assert_eq!(offset_of!(EntityBase, pitch), 84);
        assert_eq!(offset_of!(EntityBase, fall_distance), 88);
        assert_eq!(offset_of!(EntityBase, fire_ticks), 96);
        assert_eq!(offset_of!(EntityBase, portal_cooldown), 100);
        assert_eq!(offset_of!(EntityBase, tick_count), 104);
        assert_eq!(offset_of!(EntityBase, flags), 120);

        assert_eq!(offset_of!(SyncedBase, air), 0);
        assert_eq!(offset_of!(SyncedBase, ticks_frozen), 4);
        assert_eq!(offset_of!(SyncedBase, shared_flags), 8);
        assert_eq!(offset_of!(SyncedBase, pose), 9);
        assert_eq!(offset_of!(SyncedBase, bits), 10);
        assert_eq!(offset_of!(SyncedBase, dirty), 11);

        let probe = body(1, 1, Vec3::ZERO);
        let origin = &probe as *const EntityBase as usize;
        let synced = probe.synced() as *const SyncedBase as usize;
        assert_eq!(synced - origin, 108);
        assert_eq!(probe.synced().air, DEFAULT_MAX_AIR);
        assert!(!probe.synced().is_dirty());
    }

    #[test]
    fn p2_move_then_query_overlay_order() {
        let mut h = Harness::new();
        let home = Vec3::new(1.0, 64.0, 1.0);
        let far = Vec3::new(40.0, 64.0, 1.0);
        let s_home = section_for_position(home);
        let s_far = section_for_position(far);
        assert_ne!(s_home, s_far);
        let a = h.spawn_at(1, home, false);
        let b = h.spawn_at(2, Vec3::new(2.0, 64.0, 2.0), false);
        assert_eq!(order(&h.store, s_home), vec![occ(a), occ(b)]);

        let out = h.direct().set_position(occ(a), far);
        assert!(out.moved());
        assert!(out.section_changed());
        let record = out.record().expect("moved record");
        assert_eq!(record.from_section.expect("from seat").section, s_home);
        assert_eq!(record.to_section.expect("to seat").section, s_far);
        assert_eq!(record.to_pos, far);
        assert!(matches!(record.cause, MoverType::SelfMovement));
        assert_eq!(order(&h.store, s_home), vec![occ(b)]);
        assert_eq!(order(&h.store, s_far), vec![occ(a)]);
        assert_eq!(
            h.store.section_of(occ(a)),
            Some(SectionSeat {
                section: s_far,
                at: 0
            })
        );
        assert_eq!(h.store.sections().tombstone_count(), 1);

        let back = far.vector_to(home);
        let mut gate = MoveGate::arm(MoverType::SelfMovement, back);
        gate.resolve(back, None);
        let returned = h.direct().move_entity(occ(a), &gate);
        assert!(returned.moved());
        assert!(returned.section_changed());
        assert_eq!(h.store.base(a).expect("base").position(), home);
        assert_eq!(order(&h.store, s_home), vec![occ(b), occ(a)]);
        assert!(order(&h.store, s_far).is_empty());
        let seat_back = h.store.section_of(occ(a)).expect("seated");
        assert_eq!(
            seat_back,
            SectionSeat {
                section: s_home,
                at: 2
            }
        );
        assert_eq!(h.store.sections().tombstone_count(), 2);
        assert_eq!(h.store.sections().len(), 2);

        let nan = Vec3::new(f64::NAN, 64.0, 1.0);
        assert!(matches!(
            h.direct().set_position(occ(a), nan),
            MoveOutcome::Skipped
        ));
        let ghost = occ(EntityKey::from_parts(99, 1));
        assert!(matches!(
            h.direct().set_position(ghost, far),
            MoveOutcome::Missing
        ));

        {
            let mut edit = h.scoped();
            assert!(edit.set_position(occ(a), far).section_changed());
            assert_eq!(order(edit.store(), s_far), vec![occ(a)]);
            assert_eq!(order(edit.store(), s_home), vec![occ(b)]);
            assert!(edit.abort());
        }
        assert_eq!(order(&h.store, s_home), vec![occ(b), occ(a)]);
        assert!(order(&h.store, s_far).is_empty());
        assert_eq!(h.store.section_of(occ(a)), Some(seat_back));
        assert_eq!(h.store.base(a).expect("base").position(), home);
        assert_eq!(h.store.sections().tombstone_count(), 2);
    }

    #[test]
    fn p2_tick_walk_is_a_frozen_snapshot_across_removal_and_reentry() {
        let mut h = Harness::new();
        let keys: Vec<EntityKey> = (1..=4u32)
            .map(|n| h.spawn_at(n, Vec3::new(f64::from(n), 64.0, 1.0), true))
            .collect();
        let [a, b, c, d] = [occ(keys[0]), occ(keys[1]), occ(keys[2]), occ(keys[3])];
        assert_eq!(walk_all(&mut h.store), vec![a, b, c, d]);

        let mut walk = h.store.begin_tick_walk();
        assert_eq!(h.store.barrier().walks(), 1);
        assert_eq!(h.store.next_tick_occupant(&mut walk), Some(a));
        {
            let mut edit = h.scoped();
            assert!(edit.remove(keys[2], RemovalReason::Killed).is_some());
            assert!(!edit.view().is_ticking(c));
            assert!(edit.abort());
        }
        assert!(h.store.view().is_ticking(c));
        let mut rest = Vec::new();
        while let Some(o) = h.store.next_tick_occupant(&mut walk) {
            rest.push(o);
        }
        h.store.end_tick_walk(walk);
        assert_eq!(rest, vec![b, c, d]);
        assert_eq!(h.store.barrier().walks(), 0);
        assert_eq!(h.store.base(keys[2]).expect("restored").removal(), None);
        assert_eq!(h.store.tick_list().index_of(c), Some(2));

        let mut walk = h.store.begin_tick_walk();
        assert_eq!(h.store.next_tick_occupant(&mut walk), Some(a));
        let removed = h
            .direct()
            .remove(keys[2], RemovalReason::Killed)
            .expect("victim removed in the hook");
        assert_eq!(removed.tick, Some(2));
        assert!(!h.store.view().is_ticking(c));
        let mut rest = Vec::new();
        while let Some(o) = h.store.next_tick_occupant(&mut walk) {
            rest.push(o);
        }
        h.store.end_tick_walk(walk);
        assert_eq!(rest, vec![b, c, d]);
        assert!(h.store.base(keys[2]).is_none());
        let report = h.store.compact().expect("walk ended");
        assert_eq!(report.tick_entries, 1);
        assert_eq!(report.base_slots, 1);
        assert_eq!(walk_all(&mut h.store), vec![a, b, d]);

        let mut walk = h.store.begin_tick_walk();
        assert_eq!(h.store.next_tick_occupant(&mut walk), Some(a));
        {
            let mut edit = h.direct();
            assert!(edit.set_ticking(b, false));
            assert!(edit.set_ticking(b, true));
        }
        let mut rest = Vec::new();
        while let Some(o) = h.store.next_tick_occupant(&mut walk) {
            rest.push(o);
        }
        h.store.end_tick_walk(walk);
        assert_eq!(rest, vec![b, d]);
        assert_eq!(walk_all(&mut h.store), vec![a, d, b]);

        {
            let mut edit = h.scoped();
            assert!(edit.set_ticking(b, false));
            assert!(edit.set_ticking(b, true));
            assert!(edit.abort());
        }
        assert_eq!(walk_all(&mut h.store), vec![a, d, b]);
        assert_eq!(h.store.tick_list().index_of(b), Some(3));
        assert_eq!(h.store.tick_list().len(), 3);
    }

    #[test]
    fn p2_store_barrier_blocks_compact_while_walk_or_journal_is_open() {
        let mut h = Harness::new();
        let keys: Vec<EntityKey> = (1..=3u32)
            .map(|n| h.spawn_at(n, Vec3::new(f64::from(n), 64.0, 1.0), true))
            .collect();
        h.direct()
            .remove(keys[1], RemovalReason::Killed)
            .expect("removed");
        assert!(h.store.barrier().can_compact());

        let walk = h.store.begin_tick_walk();
        assert_eq!(
            h.store.compact().unwrap_err(),
            BarrierActive {
                walks: 1,
                journals: 0
            }
        );
        {
            let mut edit = h.scoped();
            assert_eq!(
                edit.compact().unwrap_err(),
                BarrierActive {
                    walks: 1,
                    journals: 1
                }
            );
            edit.begin_scope();
            assert_eq!(edit.view().barrier().journals(), 2);
            assert!(edit.abort_scope());
            assert!(!edit.abort_scope());
            assert!(edit.abort());
        }
        assert_eq!(
            h.store.compact().unwrap_err(),
            BarrierActive {
                walks: 1,
                journals: 0
            }
        );
        h.store.end_tick_walk(walk);
        assert!(h.store.compact().is_ok());

        {
            let mut edit = h.scoped();
            assert_eq!(
                edit.compact().unwrap_err(),
                BarrierActive {
                    walks: 0,
                    journals: 1
                }
            );
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
        }
        assert!(h.store.compact().is_ok());
    }

    #[test]
    fn p2_abort_after_would_be_compaction_point_restores_exact_offsets() {
        let mut h = Harness::new();
        let far = Vec3::new(40.0, 64.0, 1.0);
        let keys: Vec<EntityKey> = (1..=5u32)
            .map(|n| h.spawn_at(n, Vec3::new(f64::from(n), 64.0, 1.0), true))
            .collect();
        h.direct()
            .remove(keys[0], RemovalReason::Killed)
            .expect("pre-existing hole");
        let live = &keys[1..];
        let before = offsets(&h.store, live);
        let tombstones = h.store.sections().tombstone_count();
        let stamped = h.store.tick_list().stamped_len();
        assert_eq!(tombstones, 1);
        assert_eq!(stamped, 1);

        {
            let mut edit = h.scoped();
            edit.remove(keys[2], RemovalReason::Killed)
                .expect("removed in scope");
            assert!(edit.set_position(occ(keys[1]), far).section_changed());
            assert!(edit.set_ticking(occ(keys[3]), false));
            assert_eq!(
                edit.compact().unwrap_err(),
                BarrierActive {
                    walks: 0,
                    journals: 1
                }
            );
            assert_ne!(offsets(edit.store(), live), before);
            assert!(edit.abort());
        }

        assert_eq!(offsets(&h.store, live), before);
        assert_eq!(h.store.sections().tombstone_count(), tombstones);
        assert_eq!(h.store.tick_list().stamped_len(), stamped);
        assert_eq!(h.store.base(keys[2]).expect("restored").removal(), None);
        assert_eq!(h.store.barrier().journals(), 0);
        assert!(h.store.level_at_rest().is_some());

        let report = h.store.compact().expect("barrier released");
        assert_eq!(report.tick_entries, 1);
        for &k in live {
            let seat = h.store.section_of(occ(k)).expect("seated");
            assert!(
                h.store
                    .sections()
                    .iter_section(seat.section)
                    .any(|o| o == occ(k))
            );
            let idx = h.store.tick_list().index_of(occ(k)).expect("ticking");
            assert!((idx as usize) < h.store.tick_list().len());
        }
    }

    #[test]
    fn p2_aborted_spawn_leaves_no_row_seat_departure_or_notice() {
        let mut h = Harness::new();
        let pos = Vec3::new(1.0, 64.0, 1.0);
        let instance = h.store.instance();

        let (key, o, uuid) = {
            let mut edit = h.scoped();
            let key = edit
                .spawn(body(7, 7, pos), ColdBase::new(), bounds_at(pos), true)
                .expect("spawn");
            let o = occ(key);
            let uuid = edit.base(key).expect("base").uuid_u128();
            assert_eq!(edit.view().directory().by_id(eid(7)), Some(o));
            assert_eq!(edit.view().directory().by_uuid(uuid), Some(o));
            assert_eq!(edit.directory().route(eid(7)), Some(instance));
            assert!(edit.resolve_in(instance, eid(7)).is_some());
            assert_eq!(
                edit.view().section_of(o).map(|s| s.section),
                Some(section_for_position(pos))
            );
            assert!(edit.view().is_ticking(o));
            assert_eq!(
                edit.store().notices().staged().to_vec(),
                vec![Notice::Joined {
                    at: o,
                    id: eid(7),
                    kind: vt::PUFFERFISH
                }]
            );
            assert!(edit.store().level_at_rest().is_none());
            assert!(edit.abort());
            (key, o, uuid)
        };

        assert_eq!(h.store.directory().by_id(eid(7)), None);
        assert_eq!(h.store.directory().by_uuid(uuid), None);
        assert!(h.store.directory().is_empty());
        assert!(h.dir.is_empty());
        assert_eq!(h.store.section_of(o), None);
        assert!(h.store.sections().is_empty());
        assert!(h.store.tick_list().is_empty());
        assert!(h.store.base(key).is_none());
        assert!(h.store.cold(key).is_none());
        assert!(h.store.bounds(key).is_none());
        assert!(h.store.is_empty());
        assert!(h.store.notices().staged().is_empty());
        assert!(h.store.notices().released().is_empty());
        assert!(h.store.departures().staged().is_empty());
        assert_eq!(h.store.barrier().journals(), 0);
        assert!(h.store.level_at_rest().is_some());

        {
            let mut edit = h.scoped();
            let doomed = edit
                .spawn(body(8, 8, pos), ColdBase::new(), bounds_at(pos), true)
                .expect("spawn");
            edit.remove(doomed, RemovalReason::Discarded)
                .expect("removed in the same scope");
            assert_eq!(edit.store().departures().staged().len(), 1);
            assert_eq!(edit.store().notices().staged().len(), 2);
            assert!(edit.abort());
        }
        assert!(h.store.departures().staged().is_empty());
        assert!(h.store.notices().staged().is_empty());
        assert!(h.store.notices().released().is_empty());
        assert!(h.store.directory().is_empty());
        assert!(h.dir.is_empty());
        assert!(h.store.sections().is_empty());
        assert!(h.store.tick_list().is_empty());

        let again = h
            .direct()
            .spawn(body(7, 7, pos), ColdBase::new(), bounds_at(pos), false)
            .expect("same id and uuid spawn again without a clash");
        assert_eq!(h.store.directory().by_id(eid(7)), Some(occ(again)));
        assert_eq!(h.dir.route(eid(7)), Some(instance));
        assert!(h.store.resolve_in(instance, eid(7)).is_some());
        assert_eq!(h.store.notices().released().len(), 1);
    }

    #[test]
    fn p2_single_key_tag_writes_abort_to_identical_traversal() {
        let (mut h, key, pre, _, _) = seeded_tag_store();
        let o = occ(key);
        let pre_order = tag_order(&h.store, key);

        {
            let mut edit = h.scoped();
            {
                let mut tags = edit.tags(o).expect("live body");
                assert!(tags.add(js("extra")));
                assert!(tags.remove(&js("fill3")));
                assert!(tags.add(js("later")));
                assert!(!tags.add(js("later")));
                assert_eq!(tags.set().len(), 13);
            }
            edit.flush();
            assert_eq!(edit.store().journal().inverse().len(), 1);
            assert!(matches!(
                edit.store().journal().inverse()[0],
                Inverse::BodyTags { .. }
            ));
            assert_ne!(tags_of(edit.store(), key), pre);
            assert!(edit.abort());
        }

        assert_eq!(tag_order(&h.store, key), pre_order);
        assert_same_bucket_state(&tags_of(&h.store, key), &pre);
        assert!(h.store.level_at_rest().is_some());
    }

    #[test]
    fn p2_bulk_tag_reload_aborts_after_resize_to_identical_traversal() {
        let (mut h, key, pre, high, low) = seeded_tag_store();
        let o = occ(key);
        let pre_order = tag_order(&h.store, key);
        let bulk: Vec<JavaString> = (0..20).map(|i| js(&format!("bulk{i}"))).collect();

        {
            let mut edit = h.scoped();
            edit.tags(o)
                .expect("live body")
                .reload_in_place(bulk.clone());
            edit.flush();
            assert_eq!(edit.store().journal().inverse().len(), 1);
            let reloaded = tags_of(edit.store(), key);
            assert_eq!(reloaded.len(), 20);
            assert_ne!(reloaded, pre);
            assert!(edit.abort());
        }
        assert_eq!(tag_order(&h.store, key), pre_order);
        assert_same_bucket_state(&tags_of(&h.store, key), &pre);

        {
            let mut edit = h.scoped();
            {
                let mut tags = edit.tags(o).expect("live body");
                assert!(tags.add(js("extra")));
                tags.reload_in_place(bulk);
                assert!(tags.remove(&js("bulk0")));
            }
            edit.flush();
            assert_eq!(edit.store().journal().inverse().len(), 1);
            assert!(edit.abort());
        }
        assert_same_bucket_state(&tags_of(&h.store, key), &pre);

        {
            let mut edit = h.scoped();
            edit.tags(o)
                .expect("live body")
                .reload_in_place([low.clone(), high.clone()]);
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
        }
        let mut control = pre.cleared();
        control.extend([low, high]);
        assert_eq!(tags_of(&h.store, key), control);
        assert_eq!(tags_of(&h.store, key).len(), 2);
    }

    #[test]
    fn p2_unpublished_cold_bodies_load_tags_in_nbt_order_and_publish_them_unchanged() {
        let nbt: Vec<JavaString> = ["b", "a", "c", "d"].map(js).into();
        let mut expected = TagSet::default();
        expected.extend(nbt.clone());
        let loaded = ColdBase::load_fresh(nbt.clone());
        assert_eq!(loaded.tags(), &expected);
        let built = ColdBase::with_tags(expected.clone());
        assert_eq!(built.tags(), &expected);
        let expected_order: Vec<String> =
            expected.iter().map(JavaString::to_string_lossy).collect();

        let mut h = Harness::new();
        let pos = Vec3::new(1.0, 64.0, 1.0);
        let key = h
            .direct()
            .spawn(body(1, 1, pos), loaded, bounds_at(pos), false)
            .expect("spawn");
        assert_eq!(tag_order(&h.store, key), expected_order);
        assert_eq!(tags_of(&h.store, key), expected);

        {
            let mut edit = h.scoped();
            {
                let mut tags = edit.tags(occ(key)).expect("live body");
                assert!(tags.add(js("e")));
                assert!(tags.remove(&js("b")));
            }
            edit.flush();
            assert_eq!(edit.store().journal().inverse().len(), 1);
            assert!(edit.abort());
        }
        assert_eq!(tag_order(&h.store, key), expected_order);
        assert_same_bucket_state(&tags_of(&h.store, key), &expected);
    }

    #[test]
    fn p7_pre_existing_dirt_survives_abort_and_new_value_is_undone() {
        let mut h = Harness::new();
        let key = h.spawn_at(1, Vec3::new(1.0, 64.0, 1.0), false);
        assert!(write_int_in(
            &mut h.direct(),
            key,
            BASE_SLOT_AIR_SUPPLY,
            250
        ));
        let before = synced_of(&h.store, key);
        assert_eq!(before.air, 250);
        assert_eq!(before.dirty, 1 << BASE_SLOT_AIR_SUPPLY);

        {
            let mut edit = h.scoped();
            assert!(write_int_in(&mut edit, key, BASE_SLOT_AIR_SUPPLY, 100));
            assert!(write_int_in(&mut edit, key, BASE_SLOT_TICKS_FROZEN, 40));
            assert!(write_int_in(&mut edit, key, BASE_SLOT_AIR_SUPPLY, 90));
            assert!(!write_int_in(&mut edit, key, BASE_SLOT_TICKS_FROZEN, 40));
            assert_eq!(edit.store().journal().inverse().len(), 2);
            assert!(matches!(
                &edit.store().journal().inverse()[0],
                Inverse::Synced { slot, was_dirty: true, .. } if *slot == BASE_SLOT_AIR_SUPPLY
            ));
            assert!(matches!(
                &edit.store().journal().inverse()[1],
                Inverse::Synced { slot, was_dirty: false, .. } if *slot == BASE_SLOT_TICKS_FROZEN
            ));
            assert!(edit.abort());
        }

        let after = synced_of(&h.store, key);
        assert_eq!(after, before);
        assert_eq!(after.air, 250);
        assert_eq!(after.ticks_frozen, 0);
        assert_eq!(after.dirty, 1 << BASE_SLOT_AIR_SUPPLY);
        assert!(h.store.level_at_rest().is_some());
    }

    #[test]
    fn p7_nested_abort_inside_committed_parent_keeps_the_parent_write() {
        let mut h = Harness::new();
        let key = h.spawn_at(1, Vec3::new(1.0, 64.0, 1.0), false);

        {
            let mut edit = h.scoped();
            assert!(write_int_in(&mut edit, key, BASE_SLOT_AIR_SUPPLY, 250));
            edit.begin_scope();
            assert_eq!(edit.journal_depth(), 2);
            assert!(write_int_in(&mut edit, key, BASE_SLOT_AIR_SUPPLY, 200));
            assert!(write_int_in(&mut edit, key, BASE_SLOT_TICKS_FROZEN, 40));
            assert_eq!(edit.store().journal().inverse().len(), 3);
            assert!(edit.abort_scope());
            let mid = synced_of(edit.store(), key);
            assert_eq!(mid.air, 250);
            assert_eq!(mid.ticks_frozen, 0);
            assert_eq!(mid.dirty, 1 << BASE_SLOT_AIR_SUPPLY);
            assert_eq!(edit.store().journal().inverse().len(), 1);
            assert!(edit.store().level_at_rest().is_none());
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
        }
        assert!(h.store.level_at_rest().is_some());
        assert!(h.store.journal().is_empty());
        let committed = synced_of(&h.store, key);
        assert_eq!(committed.air, 250);
        assert_eq!(committed.dirty, 1 << BASE_SLOT_AIR_SUPPLY);

        {
            let mut edit = h.scoped();
            edit.begin_scope();
            assert!(write_int_in(&mut edit, key, BASE_SLOT_AIR_SUPPLY, 100));
            assert!(write_int_in(&mut edit, key, BASE_SLOT_TICKS_FROZEN, 9));
            assert!(matches!(edit.commit_scope(), Some(CommitOutcome::Nested)));
            assert_eq!(edit.store().journal().inverse().len(), 2);
            assert!(!edit.abort_scope());
            assert!(edit.abort());
        }
        assert_eq!(synced_of(&h.store, key), committed);
    }

    #[test]
    fn p7_committed_a_to_b_to_a_stays_dirty_and_sends_a() {
        let mut h = Harness::new();
        let key = h.spawn_at(1, Vec3::new(1.0, 64.0, 1.0), false);
        assert_eq!(synced_of(&h.store, key).air, DEFAULT_MAX_AIR);
        assert!(!synced_of(&h.store, key).is_dirty());

        {
            let mut edit = h.scoped();
            assert!(write_int_in(&mut edit, key, BASE_SLOT_AIR_SUPPLY, 200));
            assert!(write_int_in(
                &mut edit,
                key,
                BASE_SLOT_AIR_SUPPLY,
                DEFAULT_MAX_AIR
            ));
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
        }

        let base = synced_of(&h.store, key);
        assert_eq!(base.air, DEFAULT_MAX_AIR);
        assert!(base.is_slot_dirty(BASE_SLOT_AIR_SUPPLY));
        assert_eq!(
            sent(&base),
            vec![WireSyncedEntry::of(
                BASE_SLOT_AIR_SUPPLY,
                1,
                &DEFAULT_MAX_AIR
            )]
        );
        assert!(h.store.journal().is_empty());
        assert!(h.store.level_at_rest().is_some());
    }

    #[test]
    fn p7_cold_custom_name_set_and_aborted() {
        let mut h = Harness::new();
        let key = h.spawn_at(1, Vec3::new(1.0, 64.0, 1.0), false);

        {
            let mut edit = h.scoped();
            assert_eq!(
                write_custom_name_in(&mut edit, key, Some("Bob")),
                Changed::Changed
            );
            assert_eq!(
                edit.cold(key).expect("cold").custom_name(),
                Some(&Tag::String(js("Bob")))
            );
            assert!(synced_of(edit.store(), key).is_slot_dirty(BASE_SLOT_CUSTOM_NAME));
            assert!(edit.abort());
        }
        assert!(h.store.cold(key).expect("cold").custom_name().is_none());
        assert_eq!(synced_of(&h.store, key).dirty, 0);

        write_custom_name_in(&mut h.direct(), key, Some("Ann"));
        assert!(synced_of(&h.store, key).is_slot_dirty(BASE_SLOT_CUSTOM_NAME));
        {
            let mut edit = h.scoped();
            write_custom_name_in(&mut edit, key, Some("Bob"));
            write_custom_name_in(&mut edit, key, None);
            assert_eq!(edit.store().journal().inverse().len(), 1);
            assert!(edit.abort());
        }
        assert_eq!(
            h.store.cold(key).expect("cold").custom_name(),
            Some(&Tag::String(js("Ann")))
        );
        assert_eq!(synced_of(&h.store, key).dirty, 1 << BASE_SLOT_CUSTOM_NAME);
    }

    #[test]
    fn p7_pose_change_with_derived_bounds_and_section_move_aborts_whole() {
        let mut h = Harness::new();
        let home = Vec3::new(15.5, 64.0, 1.0);
        let next = Vec3::new(16.5, 64.0, 1.0);
        let s_home = section_for_position(home);
        let s_next = section_for_position(next);
        assert_ne!(s_home, s_next);
        let key = h.spawn_at(1, home, false);
        let o = occ(key);
        let bounds_before = h.store.bounds(key).expect("bounds");
        let seat_before = h.store.section_of(o).expect("seated");
        let synced_before = synced_of(&h.store, key);
        assert_eq!(synced_before.pose, EntityPose::Standing);

        let swim_home = Aabb::new(home, home.add_vector(Vec3::new(0.6, 0.6, 0.6)));
        let swim_next = Aabb::new(next, next.add_vector(Vec3::new(0.6, 0.6, 0.6)));
        {
            let mut edit = h.scoped();
            assert_eq!(
                write_pose_in(&mut edit, key, EntityPose::Swimming),
                Changed::Changed
            );
            assert_eq!(edit.view().bounds(key), Some(bounds_before));
            assert_eq!(
                edit.set_bounds(o, 0.6, 0.6, 0.4, swim_home),
                Some(bounds_before)
            );
            let delta = home.vector_to(next);
            let mut gate = MoveGate::arm(MoverType::SelfMovement, delta);
            gate.resolve(delta, Some(swim_next));
            let moved = edit.move_entity(o, &gate);
            assert!(moved.moved());
            assert!(moved.section_changed());
            assert_eq!(edit.view().bounds(key), Some(swim_next));
            assert_eq!(order(edit.store(), s_next), vec![o]);

            let inverse = edit.store().journal().inverse();
            assert!(
                inverse
                    .iter()
                    .any(|i| matches!(i, Inverse::Synced { slot, .. } if *slot == BASE_SLOT_POSE))
            );
            let derived = inverse
                .iter()
                .filter(|i| {
                    matches!(
                        i,
                        Inverse::Derived {
                            undo: DerivedUndo::Bounds { .. },
                            ..
                        }
                    )
                })
                .count();
            assert_eq!(derived, 2);
            assert!(inverse.iter().any(|i| matches!(
                i,
                Inverse::Derived {
                    undo: DerivedUndo::LatchFlags(0),
                    ..
                }
            )));
            assert!(inverse.iter().any(|i| matches!(
                i,
                Inverse::Moved {
                    from_seat: Some(_),
                    to_seat: Some(_),
                    ..
                }
            )));
            let during = synced_of(edit.store(), key);
            assert_eq!(during.pose, EntityPose::Swimming);
            assert_eq!(
                sent(&during),
                vec![WireSyncedEntry::of(BASE_SLOT_POSE, 20, &SlotPose(3))]
            );
            assert!(edit.abort());
        }
        assert_eq!(synced_of(&h.store, key), synced_before);
        assert_eq!(h.store.bounds(key), Some(bounds_before));
        assert_eq!(h.store.base(key).expect("base").position(), home);
        assert_eq!(h.store.section_of(o), Some(seat_before));
        assert_eq!(order(&h.store, s_home), vec![o]);
        assert_eq!(h.store.sections().section_len(s_next), 0);
        assert!(h.store.level_at_rest().is_some());
    }

    #[test]
    fn p7_packed_base_bits_and_the_one_byte_pose_write_through_the_real_edit_and_abort() {
        let mut h = Harness::new();
        let key = h.spawn_at(1, Vec3::new(1.0, 64.0, 1.0), false);
        let o = occ(key);
        let before = synced_of(&h.store, key);
        let bounds_before = h.store.bounds(key).expect("bounds");
        assert_eq!(size_of::<EntityPose>(), 1);
        assert_eq!((before.bits, before.dirty), (0, 0));

        {
            let mut edit = h.scoped();
            {
                let mut synced = edit.synced(o).expect("live entity");
                let mut view = synced.view::<EntityC>().expect("entity class");
                assert_eq!(view.set(EntityC::DATA_SILENT, true), Changed::Changed);
                assert_eq!(view.set(EntityC::DATA_SILENT, true), Changed::Unchanged);
                assert_eq!(view.set(EntityC::DATA_NO_GRAVITY, true), Changed::Changed);
                assert_eq!(
                    view.set(EntityC::DATA_CUSTOM_NAME_VISIBLE, true),
                    Changed::Changed
                );
                assert_eq!(
                    view.set(EntityC::DATA_POSE, SlotPose(EntityPose::Crouching.id())),
                    Changed::Changed
                );
                assert!(view.get(EntityC::DATA_SILENT));
                assert!(view.get(EntityC::DATA_NO_GRAVITY));
                assert!(view.get(EntityC::DATA_CUSTOM_NAME_VISIBLE));
                assert_eq!(view.get(EntityC::DATA_POSE), SlotPose(5));
            }
            let during = synced_of(edit.store(), key);
            assert_eq!(
                during.bits,
                SYNCED_BIT_SILENT | SYNCED_BIT_NO_GRAVITY | SYNCED_BIT_CUSTOM_NAME_VISIBLE
            );
            assert!(during.silent() && during.no_gravity() && during.custom_name_visible());
            assert_eq!(during.pose, EntityPose::Crouching);
            assert_eq!(during.pose as u8, 5);
            assert_eq!(
                during.dirty,
                (1 << BASE_SLOT_SILENT)
                    | (1 << BASE_SLOT_NO_GRAVITY)
                    | (1 << BASE_SLOT_CUSTOM_NAME_VISIBLE)
                    | (1 << BASE_SLOT_POSE)
            );
            assert_eq!(
                SyncedHost::read_plain(edit.store(), o, BASE_SLOT_SILENT),
                Some(Value::Bool(true))
            );
            assert_eq!(
                SyncedHost::read_plain(edit.store(), o, BASE_SLOT_POSE),
                Some(Value::Id(5))
            );
            assert_eq!(edit.view().bounds(key), Some(bounds_before));
            let slots: Vec<u8> = edit
                .store()
                .journal()
                .inverse()
                .iter()
                .filter_map(|inverse| match inverse {
                    Inverse::Synced {
                        slot, was_dirty, ..
                    } => {
                        assert!(!was_dirty);
                        Some(*slot)
                    }
                    Inverse::Derived {
                        undo: DerivedUndo::LatchFlags(0),
                        ..
                    } => None,
                    other => panic!("unexpected inverse {other:?}"),
                })
                .collect();
            assert_eq!(edit.store().journal().inverse().len(), 5);
            assert!(matches!(
                &edit.store().journal().inverse()[4],
                Inverse::Derived {
                    undo: DerivedUndo::LatchFlags(0),
                    ..
                }
            ));
            assert_eq!(
                slots,
                [
                    BASE_SLOT_SILENT,
                    BASE_SLOT_NO_GRAVITY,
                    BASE_SLOT_CUSTOM_NAME_VISIBLE,
                    BASE_SLOT_POSE
                ]
            );
            assert!(matches!(
                &edit.store().journal().inverse()[3],
                Inverse::Synced {
                    was: SyncedSnapshotValue::Plain(Value::Id(0)),
                    ..
                }
            ));
            assert!(edit.abort());
        }
        assert_eq!(synced_of(&h.store, key), before);
        assert_eq!(h.store.bounds(key), Some(bounds_before));
        assert_eq!(
            SyncedHost::read_plain(&h.store, o, BASE_SLOT_NO_GRAVITY),
            Some(Value::Bool(false))
        );
        assert!(h.store.level_at_rest().is_some());
    }

    #[test]
    fn p7_typed_live_views_turn_view_and_player_journal_routes() {
        let mut h = Harness::new();
        let pos = Vec3::new(1.0, 64.0, 1.0);
        let zombie = h.spawn_kind(1, vt::ZOMBIE, pos);
        let dragon = h.spawn_kind(2, vt::ENDER_DRAGON, pos);
        let item = h.spawn_kind(3, vt::ITEM, pos);
        assert!(matches!(h.store.body(zombie), Some(FamilyBody::Mob(_))));
        assert!(matches!(h.store.body(dragon), Some(FamilyBody::Dragon(_))));
        assert!(matches!(h.store.body(item), Some(FamilyBody::Item(_))));
        assert_eq!(h.store.body(zombie).expect("body").health(), Some(1.0));

        {
            let mut edit = h.scoped();
            {
                let mut synced = edit.synced(occ(zombie)).expect("live zombie");
                let mut living = synced.view::<LivingEntityC>().expect("living");
                assert_eq!(
                    living.set(LivingEntityC::DATA_HEALTH_ID, 6.0),
                    Changed::Changed
                );
            }
            {
                let mut synced = edit.synced(occ(zombie)).expect("live zombie");
                let mut mob = synced.view::<MobC>().expect("mob");
                assert_eq!(mob.set(MobC::DATA_MOB_FLAGS_ID, 1), Changed::Changed);
            }
            {
                let mut synced = edit.synced(occ(dragon)).expect("live dragon");
                let mut living = synced.view::<LivingEntityC>().expect("living");
                assert_eq!(
                    living.set(LivingEntityC::DATA_HEALTH_ID, 200.0),
                    Changed::Changed
                );
            }
            {
                let mut synced = edit.synced(occ(dragon)).expect("live dragon");
                let mut d = synced.view::<EnderDragonC>().expect("dragon");
                assert_eq!(d.set(EnderDragonC::DATA_PHASE, 5), Changed::Changed);
            }
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
        }
        let mob = h.store.body(zombie).expect("body");
        assert_eq!(
            (mob.health(), mob.no_ai(), mob.is_dead_or_dying()),
            (Some(6.0), true, false)
        );
        assert_eq!(h.store.body(dragon).expect("body").health(), Some(200.0));
        assert_eq!(
            h.store
                .body(dragon)
                .expect("body")
                .dragon()
                .expect("dragon")
                .data_phase,
            5
        );

        {
            let mut edit = h.direct();
            let mut z_live = edit.body_live(zombie).expect("live body");
            assert_eq!(z_live.health(), Some(6.0));
            assert!(z_live.set_ai_cooldown(12));
            assert!(!z_live.set_pickup_delay(4));
            assert_eq!(z_live.ai_cooldown(), Some(12));
            let (mut a, mut b) = edit
                .body_pair_live(zombie, item)
                .expect("two disjoint live bodies");
            assert!(a.set_ai_cooldown(20));
            assert!(b.set_pickup_delay(10));
            assert!(edit.body_pair_live(zombie, zombie).is_none());

            let (mut actor, query) = edit.turn_view(zombie).expect("split turn view");
            assert_eq!(actor.key(), zombie);
            assert_eq!(actor.base().position(), pos);
            assert!(query.base(zombie).is_none());
            assert!(query.body(zombie).is_none());
            let neighbour = query.base(dragon).expect("neighbour base visible");
            assert_eq!(neighbour.position(), pos);
            assert_eq!(query.body(dragon).and_then(FamilyBody::health), Some(200.0));
            assert!(query.cold(dragon).is_some());
            assert_eq!(
                query.section_of(occ(dragon)).map(|s| s.section),
                Some(section_for_position(pos))
            );
            assert!(
                query
                    .iter_section(section_for_position(pos))
                    .any(|o| o == occ(dragon))
            );
            assert_eq!(query.iter_bases().count(), 2);
            actor.set_velocity(Vec3::new(0.5, 0.0, -0.25));
            actor.set_rotation(45.0, -10.0);
            actor.set_portal_cooldown(7);
            assert!(actor.body_mut().set_ai_cooldown(33));
            assert!(query.riding().passengers_of(occ(dragon)).is_empty());
        }
        assert_eq!(
            h.store.base(zombie).expect("base").velocity,
            Vec3::new(0.5, 0.0, -0.25)
        );
        assert_eq!(h.store.base(zombie).expect("base").portal_cooldown, 7);
        assert_eq!(
            h.direct().body_live(zombie).expect("live").ai_cooldown(),
            Some(33)
        );

        {
            let mut edit = h.scoped();
            edit.remove(zombie, RemovalReason::Killed).expect("removed");
            assert!(edit.body_live(zombie).is_none() && edit.body(zombie).is_none());
            assert!(edit.body_pair_live(zombie, dragon).is_none());
            assert!(edit.turn_view(zombie).is_none());
        }
        assert!(h.direct().body_live(zombie).is_some());

        let player = PlayerBody {
            key: PlayerKey::from_parts(0, NonZeroU32::MIN),
            guard: BodyGuard::FIRST,
        };
        let at = ServerOccupant::Player(player);
        let init_cold = ColdBase::load_fresh([js("alpha"), js("beta")]);
        let init_tags = init_cold.tags().clone();
        assert_eq!(
            h.direct().register_player_body(
                player,
                PlayerSyncedBody::with_health_and_cold(20.0, init_cold)
            ),
            Ok(())
        );
        {
            let mut edit = h.direct();
            let mut p_live = edit.player_live(player).expect("registered body");
            assert_eq!(p_live.health(), 20.0);
            assert_eq!(p_live.cold().tags(), &init_tags);
            p_live.set_pose(Vec3::new(3.0, 65.0, 4.0), 90.0, 15.0);
            p_live.set_portal_cooldown(5);
        }
        let cell = h.store.player_body(player).expect("registered body");
        assert_eq!(cell.position(), Vec3::new(3.0, 65.0, 4.0));
        assert_eq!(cell.portal_cooldown(), 5);

        {
            let mut edit = h.scoped();
            {
                let mut synced = edit.synced(at).expect("player occupant");
                let mut view = synced.view::<LivingEntityC>().expect("living class");
                assert_eq!(
                    view.set(LivingEntityC::DATA_HEALTH_ID, 0.0),
                    Changed::Changed
                );
            }
            {
                let mut synced = edit.synced(at).expect("player occupant");
                let mut view = synced.view::<PlayerC>().expect("player class");
                assert_eq!(view.set(PlayerC::DATA_SCORE_ID, 12), Changed::Changed);
            }
            {
                let mut tags = edit.tags(at).expect("player tags");
                assert!(tags.add(js("gamma")));
                assert!(tags.remove(&js("alpha")));
            }
            let live_cell = edit.player_body(player).expect("registered body");
            assert!(live_cell.is_dead_or_dying());
            assert_eq!(live_cell.score(), 12);
            assert!(
                live_cell
                    .synced_slots()
                    .header
                    .is_dirty(SyncedHeader::bit_of(9))
            );
            assert!(live_cell.cold().tags().contains(&js("gamma")));
            assert!(!live_cell.cold().tags().contains(&js("alpha")));
        }
        assert_unwound(&h.lives, &h.store);
        let cell = h.store.player_body(player).expect("registered body");
        assert_eq!(cell.health(), 20.0);
        assert_eq!(cell.score(), 0);
        assert!(!cell.synced_slots().header.any_dirty());
        assert_same_bucket_state(cell.cold().tags(), &init_tags);
        assert_eq!(h.direct().unregister_player_body(player), Ok(()));
        assert!(h.direct().synced(at).is_none());
        assert!(h.direct().tags(at).is_none());
    }

    #[test]
    fn p7_exact_player_body_synced_write_aborts_and_level_rest_follows_the_journal() {
        let record = PlayerKey::from_parts(0, NonZeroU32::MIN);
        let first = PlayerBody {
            key: record,
            guard: BodyGuard::FIRST,
        };
        let second = PlayerBody {
            key: record,
            guard: BodyGuard::FIRST.next().expect("second body guard"),
        };
        let (p1, p2) = (
            ServerOccupant::Player(first),
            ServerOccupant::Player(second),
        );
        assert_ne!(p1, p2);
        let mut h = Harness::new();
        {
            let mut edit = h.direct();
            assert_eq!(
                edit.register_player_body(first, PlayerSyncedBody::new()),
                Ok(())
            );
            assert_eq!(
                edit.register_player_body(second, PlayerSyncedBody::new()),
                Ok(())
            );
        }
        let base_of =
            |store: &Store, body| *store.player_body(body).expect("registered").synced_base();
        assert_eq!(base_of(&h.store, first), SyncedBase::default());
        assert!(h.store.level_at_rest().is_some());

        {
            let mut edit = h.scoped();
            assert!(edit.store().level_at_rest().is_none());
            assert!(edit.store().journal().level_at_rest().is_none());
            assert!(edit.is_journal_open());
            assert_eq!(set_air_of(&mut edit, p1, 120), Changed::Changed);
            assert!(edit.is_synced_captured(p1, BASE_SLOT_AIR_SUPPLY));
            assert!(!edit.is_synced_captured(p2, BASE_SLOT_AIR_SUPPLY));
            assert_eq!(set_air_of(&mut edit, p1, 110), Changed::Changed);
            assert_eq!(set_air_of(&mut edit, p2, 80), Changed::Changed);
            assert_eq!(edit.store().journal().inverse().len(), 2);
            assert_eq!(base_of(edit.store(), first).air, 110);
            assert_eq!(base_of(edit.store(), second).air, 80);
            assert!(edit.store().level_at_rest().is_none());
            assert!(edit.abort());
        }
        assert_eq!(base_of(&h.store, first), SyncedBase::default());
        assert_eq!(base_of(&h.store, second), SyncedBase::default());
        assert!(h.store.level_at_rest().is_some());
        assert_eq!(h.store.barrier().journals(), 0);
        assert!(h.store.journal().is_empty());

        {
            let mut edit = h.scoped();
            assert!(edit.store().level_at_rest().is_none());
            assert_eq!(set_air_of(&mut edit, p1, 60), Changed::Changed);
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
        }
        assert!(h.store.level_at_rest().is_some());
        assert!(h.store.journal().is_empty());
        let committed = base_of(&h.store, first);
        assert_eq!(committed.air, 60);
        assert!(committed.is_slot_dirty(BASE_SLOT_AIR_SUPPLY));
    }

    #[test]
    fn p7_a_pinned_scope_holds_the_level_until_commit_and_a_dropped_edit_releases_it() {
        let World {
            mut lives,
            mut dir,
            mut store,
            item,
            ..
        } = world();
        let instance = store.instance();
        assert_eq!(lives.pins(instance), Some(0));
        {
            let pin = lives.pin(store.lifetime()).expect("open instance");
            let mut edit = store.edit_server(&mut dir, pin);
            assert_eq!(lives.pins(instance), Some(1));
            assert_eq!(edit.journal_depth(), 1);
            assert_eq!(lives.close(instance), Err(CloseRefused::Busy { pins: 1 }));
            edit.remove(item, RemovalReason::Killed).expect("removed");
            assert_eq!(edit.view().barrier().journals(), 1);
        }
        assert_unwound(&lives, &store);
        assert!(store.base(item).expect("restored").removal().is_none());

        let pin = lives.pin(store.lifetime()).expect("open instance");
        let mut edit = store.edit_server(&mut dir, pin);
        edit.remove(item, RemovalReason::Killed).expect("removed");
        assert!(edit.commit_scope().is_none());
        assert_eq!(lives.close(instance), Err(CloseRefused::Busy { pins: 1 }));
        assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
        assert_unwound(&lives, &store);
        assert!(store.base(item).is_none());
        assert_eq!(lives.close(instance).map(|l| l.instance), Ok(instance));
    }

    #[test]
    fn p7_a_dropped_edit_unwinds_an_entity_removal_and_its_ride_edges() {
        let World {
            lives,
            mut dir,
            mut store,
            boat,
            rider,
            ..
        } = world();
        let (vehicle, passenger) = (occ(boat), occ(rider));
        assert_eq!(store.riding().vehicle_of(passenger), Some(vehicle));
        assert_eq!(store.riding().ride_state_raw(vehicle), latched());
        let seat = store.section_of(passenger);
        {
            let pin = lives.pin(store.lifetime()).expect("open instance");
            let mut edit = store.edit_server(&mut dir, pin);
            edit.remove(rider, RemovalReason::Killed).expect("removed");
            assert!(edit.base(rider).is_none());
            assert_eq!(edit.view().riding().vehicle_of(passenger), None);
            assert_eq!(edit.view().riding().ride_state_raw(vehicle), None);
            assert!(edit.view().riding().passengers_of(vehicle).is_empty());
        }
        assert_unwound(&lives, &store);
        assert_eq!(store.base(rider).expect("restored").removal(), None);
        assert_eq!(store.riding().vehicle_of(passenger), Some(vehicle));
        assert_eq!(store.riding().passengers_of(vehicle), [passenger]);
        assert_eq!(store.riding().ride_state_raw(vehicle), latched());
        assert_eq!(store.section_of(passenger), seat);
        assert_eq!(store.directory().by_id(eid(2)), Some(passenger));
    }

    #[test]
    fn p7_a_dropped_edit_restores_the_replaced_rider_and_the_jump_latch() {
        let World {
            lives,
            mut dir,
            mut store,
            boat,
            rider,
            ..
        } = world();
        let (vehicle, first) = (occ(boat), occ(rider));
        let pos = Vec3::new(1.0, 64.0, 1.0);
        {
            let pin = lives.pin(store.lifetime()).expect("open instance");
            let mut edit = store.edit_server(&mut dir, pin);
            edit.remove(rider, RemovalReason::Killed).expect("removed");
            let second = occ(edit
                .spawn(
                    body_of(4, vt::ZOMBIE, pos),
                    ColdBase::new(),
                    bounds_at(pos),
                    false,
                )
                .expect("spawn"));
            edit.start_riding(second, vehicle, false, &OpenRules)
                .expect("seated");
            assert!(edit.latch_jump(vehicle, 77));
            assert_eq!(edit.view().riding().passengers_of(vehicle), [second]);
            assert_eq!(edit.view().riding().vehicle_of(first), None);
            assert_eq!(
                edit.view().riding().ride_state_raw(vehicle),
                Some(RideState::new(Some(77)))
            );
        }
        assert_unwound(&lives, &store);
        assert_eq!(store.riding().passengers_of(vehicle), [first]);
        assert_eq!(store.riding().vehicle_of(first), Some(vehicle));
        assert_eq!(store.riding().ride_state_raw(vehicle), latched());
        assert_eq!(store.directory().by_id(eid(4)), None);
        assert_eq!(dir.route(eid(4)), None);
        assert_eq!(store.len(), 3);
    }

    #[test]
    fn p7_a_replacement_slot_generation_never_inherits_a_left_behind_ride_edge() {
        let pos = Vec3::new(1.0, 64.0, 1.0);
        let mut h = Harness::new();
        let boat = h.spawn_kind(1, vt::OAK_BOAT, pos);
        let old = h.spawn_kind(2, vt::ZOMBIE, pos);
        let (vehicle, rider) = (occ(boat), occ(old));
        let successor = occ(EntityKey::from_parts(old.slot(), old.r#gen() + 1));
        let successor_boat = occ(EntityKey::from_parts(boat.slot(), boat.r#gen() + 1));
        assert_ne!(rider, successor);

        let mut graph = RidingGraph::<Occ>::new();
        graph
            .start_riding(rider, vehicle, false, &OpenRules)
            .expect("seated");
        assert_eq!(graph.vehicle_of(rider), Some(vehicle));
        assert_eq!(graph.vehicle_of(successor), None);
        assert!(!graph.is_passenger(successor));
        assert_eq!(graph.seat_of(successor), None);
        assert!(graph.passengers_of(successor_boat).is_empty());
        assert!(!graph.has_passengers(successor_boat));
        assert!(!graph.has_indirect_passenger(successor_boat, rider));
        assert!(graph.stop_riding(successor).is_none());
        assert!(graph.detach_all(successor).is_empty());
        assert_eq!(graph.vehicle_of(rider), Some(vehicle));
        assert_eq!(graph.passengers_of(vehicle), [rider]);

        h.direct()
            .start_riding(rider, vehicle, false, &OpenRules)
            .expect("seated");
        assert!(h.direct().remove(old, RemovalReason::Killed).is_some());
        assert!(h.store.base(old).is_none());
        assert_eq!(h.store.riding().vehicle_of(rider), None);
        assert_eq!(h.store.riding().vehicle_of(successor), None);
        assert!(h.store.riding().passengers_of(vehicle).is_empty());
        let reborn = occ(h.spawn_kind(5, vt::ZOMBIE, pos));
        assert_eq!(h.store.riding().vehicle_of(reborn), None);
        assert!(!h.store.riding().is_passenger(reborn));
    }

    #[test]
    fn p7_a_dropped_edit_unwinds_a_synced_slot_write_and_an_identity_assignment() {
        let World {
            lives,
            mut dir,
            mut store,
            item,
            ..
        } = world();
        let o = occ(item);
        let before = synced_of(&store, item);
        let canonical = SlotIdentity::Canonical(CanonicalId::EmptyStack);
        {
            let held = store
                .body(item)
                .and_then(FamilyBody::item)
                .expect("item slots");
            assert_eq!(held.data_item.identity(), canonical);
        }
        {
            let pin = lives.pin(store.lifetime()).expect("open instance");
            let mut edit = store.edit_server(&mut dir, pin);
            {
                let mut synced = edit.synced(o).expect("live entity");
                let mut view = synced.view::<EntityC>().expect("entity class");
                assert_eq!(view.set(EntityC::DATA_SILENT, true), Changed::Changed);
                assert_eq!(
                    view.set(EntityC::DATA_POSE, SlotPose(EntityPose::Sleeping.id())),
                    Changed::Changed
                );
                assert_eq!(view.set(EntityC::DATA_AIR_SUPPLY_ID, 7), Changed::Changed);
            }
            {
                let mut synced = edit.synced(o).expect("live entity");
                let mut view = synced.view::<ItemEntityC>().expect("item class");
                assert_eq!(
                    view.assign(
                        ItemEntityC::DATA_ITEM,
                        IdentityAssign::Distinct(SlotItemStack::new(3, 5))
                    ),
                    Changed::Changed
                );
                assert_eq!(
                    view.get_identified(ItemEntityC::DATA_ITEM).value().count(),
                    5
                );
            }
            assert_eq!(edit.journal_depth(), 1);
            assert_eq!(lives.pins(edit.lifetime().instance), Some(1));
        }
        assert_unwound(&lives, &store);
        assert_eq!(synced_of(&store, item), before);
        let held = store
            .body(item)
            .and_then(FamilyBody::item)
            .expect("item slots");
        assert_eq!(held.data_item.identity(), canonical);
        assert!(held.data_item.value().is_empty());
        assert!(!store.body(item).expect("body").header().any_dirty());
    }

    #[test]
    fn p7_a_dropped_edit_unwinds_a_tracker_admission_and_retirement_with_their_outputs() {
        let World {
            lives,
            mut dir,
            mut store,
            ..
        } = world();
        let before = store.tracker().clone();
        assert_eq!(before.len(), 1);
        let audience = Audience::single(conn(2), ViewerCaps::SUNRISE);
        {
            let pin = lives.pin(store.lifetime()).expect("open instance");
            let mut edit = store.edit_server(&mut dir, pin);
            {
                let mut tracking = edit.tracking();
                tracking.admit(track_row(2), audience.clone(), pair_inputs(2));
                let admitted = tracking.order().get(2).expect("admitted row");
                assert!(admitted.seen_by().contains(conn(2)));
                assert_eq!(admitted.seen_by().to_audience(), audience);
                assert!(tracking.retire(1));
                assert!(!tracking.order().contains(1));
            }
            assert_eq!(edit.view().tracker().len(), 1);
            assert!(edit.view().tracker().contains(2));
        }
        assert_unwound(&lives, &store);
        assert_eq!(*store.tracker(), before);
        assert!(store.tracker().contains(1) && !store.tracker().contains(2));
        assert!(
            store
                .tracker()
                .get(1)
                .expect("restored row")
                .seen_by()
                .contains(conn(1))
        );

        let pin = lives.pin(store.lifetime()).expect("open instance");
        let mut edit = store.edit_server(&mut dir, pin);
        edit.tracking()
            .admit(track_row(2), audience.clone(), pair_inputs(2));
        assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
        assert_eq!(lives.pins(store.instance()), Some(0));
        let out = store.drain_tracker_stream().collect::<Vec<_>>();
        assert_eq!(out.len(), 1);
        assert!(matches!(&out[0], TrackOutput::Pair { id: 2, to, .. } if *to == audience));
        assert!(store.tracker().contains(2));
    }

    #[test]
    fn p7_one_dropped_edit_unwinds_removal_rider_replacement_slot_write_and_admission_together() {
        let World {
            lives,
            mut dir,
            mut store,
            boat,
            rider,
            item,
        } = world();
        let (vehicle, first) = (occ(boat), occ(rider));
        let pos = Vec3::new(1.0, 64.0, 1.0);
        let synced_before = synced_of(&store, item);
        let tracker_before = store.tracker().clone();
        let len_before = store.len();
        {
            let pin = lives.pin(store.lifetime()).expect("open instance");
            let mut edit = store.edit_server(&mut dir, pin);
            assert_eq!(lives.pins(edit.lifetime().instance), Some(1));
            edit.remove(rider, RemovalReason::Killed).expect("removed");
            let second = occ(edit
                .spawn(
                    body_of(4, vt::ZOMBIE, pos),
                    ColdBase::new(),
                    bounds_at(pos),
                    false,
                )
                .expect("spawn"));
            edit.start_riding(second, vehicle, false, &OpenRules)
                .expect("seated");
            assert!(edit.latch_jump(vehicle, 77));
            {
                let mut synced = edit.synced(occ(item)).expect("live entity");
                let mut view = synced.view::<EntityC>().expect("entity class");
                assert_eq!(view.set(EntityC::DATA_NO_GRAVITY, true), Changed::Changed);
            }
            {
                let mut tracking = edit.tracking();
                tracking.admit(
                    track_row(2),
                    Audience::single(conn(2), ViewerCaps::VANILLA),
                    pair_inputs(2),
                );
                assert!(tracking.retire(1));
            }
            assert_eq!(edit.view().barrier().journals(), 1);
        }
        assert_unwound(&lives, &store);
        assert_eq!(store.len(), len_before);
        assert_eq!(store.base(rider).expect("restored").removal(), None);
        assert_eq!(store.riding().passengers_of(vehicle), [first]);
        assert_eq!(store.riding().ride_state_raw(vehicle), latched());
        assert_eq!(synced_of(&store, item), synced_before);
        assert_eq!(*store.tracker(), tracker_before);
        assert_eq!(store.directory().by_id(eid(4)), None);
        assert_eq!(dir.route(eid(4)), None);
    }

    #[test]
    fn p7_turn_view_split_borrows_and_live_setters_abort_through_journal() {
        let mut h = Harness::new();
        let pos = Vec3::new(1.0, 64.0, 1.0);
        let zombie = h.spawn_kind(1, vt::ZOMBIE, pos);
        let dragon = h.spawn_kind(2, vt::ENDER_DRAGON, pos);
        let item = h.spawn_kind(3, vt::ITEM, pos);
        let p1 = PlayerBody {
            key: PlayerKey::from_parts(0, NonZeroU32::MIN),
            guard: BodyGuard::FIRST,
        };
        let p2 = PlayerBody {
            key: PlayerKey::from_parts(1, NonZeroU32::MIN),
            guard: BodyGuard::FIRST,
        };
        {
            let mut edit = h.direct();
            edit.register_player_body(
                p1,
                PlayerSyncedBody::with_health(20.0).with_pose(Vec3::new(5.0, 70.0, 5.0), 15.0, 5.0),
            )
            .expect("register p1");
            edit.register_player_body(
                p2,
                PlayerSyncedBody::with_health(18.0).with_pose(Vec3::new(9.0, 70.0, 9.0), 0.0, 0.0),
            )
            .expect("register p2");
            let (mut actor, _) = edit.turn_view(item).expect("item turn");
            actor.set_velocity(Vec3::new(0.1, 0.2, 0.3));
            actor.set_rotation(10.0, -5.0);
            actor.set_fall_distance(1.5);
            assert!(actor.set_pickup_delay(7));
        }

        let item_base_before = *h.store.base(item).expect("item base");
        let item_delay_before = h
            .direct()
            .body_live(item)
            .and_then(|b| b.pickup_delay())
            .expect("item delay");
        let zombie_base_before = *h.store.base(zombie).expect("zombie base");
        let p1_pos_before = h.store.player_body(p1).expect("p1").position();
        let p1_yaw_before = h.store.player_body(p1).expect("p1").yaw();
        let p1_pitch_before = h.store.player_body(p1).expect("p1").pitch();
        let p1_cd_before = h.store.player_body(p1).expect("p1").portal_cooldown();

        {
            let mut edit = h.scoped();
            {
                let (mut actor, query) = edit.turn_view(item).expect("split item turn");
                assert_eq!(query.actor(), occ(item));
                assert!(query.base(item).is_none());
                assert!(query.body(item).is_none());
                assert_eq!(query.base(zombie).map(|b| b.id), Some(eid(1)));
                assert_eq!(query.base(dragon).map(|b| b.id), Some(eid(2)));
                assert!(matches!(query.body(dragon), Some(FamilyBody::Dragon(_))));
                assert_eq!(
                    query.player_body(p1).map(PlayerSyncedBody::health),
                    Some(20.0)
                );
                assert_eq!(query.iter_bases().count(), 2);

                actor.set_velocity(Vec3::new(9.0, -4.0, 2.0));
                actor.set_velocity(Vec3::new(11.0, -1.0, 3.0));
                actor.set_rotation(180.0, 45.0);
                actor.set_fall_distance(22.0);
                actor.set_on_ground(true);
                assert!(actor.set_pickup_delay(40));
                assert!(actor.set_pickup_delay(55));
            }
            {
                let (mut actor, query) = edit.turn_view(zombie).expect("split zombie turn");
                assert!(query.base(zombie).is_none());
                assert_eq!(
                    query.base(item).map(|b| b.velocity),
                    Some(Vec3::new(11.0, -1.0, 3.0))
                );
                assert!(actor.set_ai_cooldown(88));
                actor.set_fire_ticks(120);
                actor.set_portal_cooldown(15);
            }
            {
                let (mut p_live, query) = edit.player_turn_view(p1).expect("split player turn");
                assert_eq!(query.actor(), ServerOccupant::Player(p1));
                assert!(query.player_body(p1).is_none());
                assert_eq!(
                    query.player_body(p2).map(PlayerSyncedBody::health),
                    Some(18.0)
                );
                assert_eq!(query.base(zombie).map(|b| b.fire_ticks), Some(120));
                p_live.set_pos(Vec3::new(99.0, 80.0, -12.0));
                p_live.set_pos(Vec3::new(105.0, 81.0, -14.0));
                p_live.set_rotation(270.0, -30.0);
                p_live.set_portal_cooldown(25);
            }
            let base_snaps = edit
                .store()
                .journal()
                .inverse()
                .iter()
                .filter(|inv| matches!(inv, Inverse::BaseSnapshot { .. }))
                .count();
            let body_snaps = edit
                .store()
                .journal()
                .inverse()
                .iter()
                .filter(|inv| matches!(inv, Inverse::BodySnapshot { .. }))
                .count();
            let player_snaps = edit
                .store()
                .journal()
                .inverse()
                .iter()
                .filter(|inv| matches!(inv, Inverse::PlayerBaseSnapshot { .. }))
                .count();
            assert_eq!((base_snaps, body_snaps, player_snaps), (2, 2, 1));
            assert!(
                edit.base(item)
                    .expect("item")
                    .flags
                    .contains(BaseFlags::ON_GROUND)
            );
        }

        assert_unwound(&h.lives, &h.store);
        assert_eq!(*h.store.base(item).expect("item base"), item_base_before);
        assert_eq!(
            h.direct().body_live(item).and_then(|b| b.pickup_delay()),
            Some(item_delay_before)
        );
        assert_eq!(
            *h.store.base(zombie).expect("zombie base"),
            zombie_base_before
        );
        assert_eq!(
            h.direct().body_live(zombie).and_then(|b| b.ai_cooldown()),
            Some(0)
        );
        let p1_after = h.store.player_body(p1).expect("p1 restored");
        assert_eq!(p1_after.position(), p1_pos_before);
        assert_eq!(
            (p1_after.yaw(), p1_after.pitch()),
            (p1_yaw_before, p1_pitch_before)
        );
        assert_eq!(p1_after.portal_cooldown(), p1_cd_before);
    }

    #[test]
    fn p7_player_body_lifecycle_refuses_duplicate_and_aborts_to_exact_tag_order() {
        let mut h = Harness::new();
        let (seed, _, _) = seed_tags();
        let mut init_cold = ColdBase::load_fresh(seed.clone());
        let mut initial_tags = init_cold.tags().clone();
        assert!(initial_tags.insert(js("extra")));
        init_cold.set_initial_tags(initial_tags.clone());
        let expected_order: Vec<String> = initial_tags
            .iter()
            .map(JavaString::to_string_lossy)
            .collect();

        let player = PlayerBody {
            key: PlayerKey::from_parts(3, NonZeroU32::MIN),
            guard: BodyGuard::FIRST,
        };
        let ghost = PlayerBody {
            key: PlayerKey::from_parts(9, NonZeroU32::MIN),
            guard: BodyGuard::FIRST,
        };
        let brand_new = PlayerBody {
            key: PlayerKey::from_parts(4, NonZeroU32::MIN),
            guard: BodyGuard::FIRST,
        };

        {
            let mut edit = h.scoped();
            assert_eq!(
                edit.register_player_body(
                    player,
                    PlayerSyncedBody::with_health_and_cold(19.0, init_cold).with_pose(
                        Vec3::new(4.0, 65.0, 6.0),
                        30.0,
                        -5.0
                    ),
                ),
                Ok(())
            );
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
        }

        {
            let mut edit = h.scoped();
            assert_eq!(
                edit.register_player_body(player, PlayerSyncedBody::new()),
                Err(PlayerBodyError::AlreadyRegistered(player))
            );
            assert_eq!(
                edit.unregister_player_body(ghost),
                Err(PlayerBodyError::NotRegistered(ghost))
            );
            assert_eq!(edit.unregister_player_body(player), Ok(()));
            let replacement_cold = ColdBase::load_fresh([js("replaced_only")]);
            assert_eq!(
                edit.register_player_body(
                    player,
                    PlayerSyncedBody::with_health_and_cold(5.0, replacement_cold),
                ),
                Ok(())
            );
            assert_eq!(
                edit.register_player_body(brand_new, PlayerSyncedBody::with_health(10.0)),
                Ok(())
            );
            assert_eq!(
                edit.player_body(player).map(PlayerSyncedBody::health),
                Some(5.0)
            );
            assert!(
                edit.player_body(player)
                    .expect("tentative replacement")
                    .cold()
                    .tags()
                    .contains(&js("replaced_only"))
            );
            assert!(edit.player_body(brand_new).is_some());
        }

        assert_unwound(&h.lives, &h.store);
        assert!(h.store.player_body(brand_new).is_none());
        let restored = h.store.player_body(player).expect("prior player restored");
        assert_eq!(restored.health(), 19.0);
        assert_eq!(restored.position(), Vec3::new(4.0, 65.0, 6.0));
        let restored_order: Vec<String> = restored
            .cold()
            .tags()
            .iter()
            .map(JavaString::to_string_lossy)
            .collect();
        assert_eq!(restored_order, expected_order);
        assert_same_bucket_state(restored.cold().tags(), &initial_tags);
    }

    #[test]
    fn p7_server_edit_dragon_spawn_with_parts_and_abort_unwinds_server_directory() {
        let (mut lives, mut store) = open_store();
        let mut dir = ServerDirectory::default();
        let instance = store.instance();
        let pos = Vec3::new(0.0, 80.0, 0.0);
        let dragon_id = eid(100);
        let part_ids: Vec<EntityId> = (101..=108).map(eid).collect();
        let dragon_base = body_of(100, vt::ENDER_DRAGON, pos);
        let dragon_uuid = dragon_base.uuid_u128();

        {
            let pin = lives.pin(store.lifetime()).expect("open instance");
            let mut edit = ServerEdit::open(&mut store, &mut dir, pin);
            assert_eq!(lives.close(instance), Err(CloseRefused::Busy { pins: 1 }));
            let key = edit
                .spawn_with_body_and_parts(
                    dragon_base,
                    ColdBase::new(),
                    bounds_at(pos),
                    FamilyBody::for_kind(vt::ENDER_DRAGON),
                    &part_ids,
                    true,
                )
                .expect("dragon with 8 parts");
            let occ_dragon = occ(key);
            assert_eq!(edit.directory().len(), 9);
            assert_eq!(edit.directory().route(dragon_id), Some(instance));
            assert_eq!(
                edit.resolve_in(instance, dragon_id),
                Some(ServerTarget::Entity(DirectoryEntry {
                    level: instance,
                    occupant: occ_dragon,
                }))
            );
            assert_eq!(
                edit.view().directory().by_uuid(dragon_uuid),
                Some(occ_dragon)
            );
            for (index, &part_id) in part_ids.iter().enumerate() {
                assert_eq!(edit.directory().route(part_id), Some(instance));
                assert_eq!(
                    edit.resolve_in(instance, part_id),
                    Some(ServerTarget::Part(PartAlias {
                        level: instance,
                        dragon: dragon_id,
                        dragon_occupant: occ_dragon,
                        part: index as u8,
                    }))
                );
            }
            let clash = edit.spawn(
                body_of(101, vt::ZOMBIE, pos),
                ColdBase::new(),
                bounds_at(pos),
                false,
            );
            assert!(matches!(clash, Err(ServerClash::Part(_))));
        }

        assert_unwound(&lives, &store);
        assert!(store.is_empty());
        assert!(dir.is_empty());
        assert_eq!(dir.len(), 0);
        assert_eq!(dir.route(dragon_id), None);
        assert_eq!(store.resolve_in(instance, dragon_id), None);
        assert_eq!(store.directory().by_uuid(dragon_uuid), None);
        for &part_id in &part_ids {
            assert_eq!(dir.route(part_id), None);
            assert_eq!(store.resolve_in(instance, part_id), None);
        }
        assert_eq!(lives.close(instance).map(|l| l.instance), Ok(instance));
    }

    #[test]
    fn p7_server_edit_deferred_dragon_removal_retires_directory_only_at_root_commit() {
        let (mut lives, mut store) = open_store();
        let mut dir = ServerDirectory::default();
        let instance = store.instance();
        let pos = Vec3::new(0.0, 80.0, 0.0);
        let dragon_id = eid(200);
        let part_ids: Vec<EntityId> = (201..=208).map(eid).collect();
        let dragon_base = body_of(200, vt::ENDER_DRAGON, pos);
        let dragon_uuid = dragon_base.uuid_u128();

        let dragon = {
            let pin = lives.pin(store.lifetime()).expect("open instance");
            let mut edit = store.edit_server(&mut dir, pin);
            let key = edit
                .spawn_with_body_and_parts(
                    dragon_base,
                    ColdBase::new(),
                    bounds_at(pos),
                    FamilyBody::for_kind(vt::ENDER_DRAGON),
                    &part_ids,
                    true,
                )
                .expect("dragon");
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
            key
        };
        assert_eq!(dir.len(), 9);
        assert_eq!(lives.pins(instance), Some(0));

        {
            let pin = lives.pin(store.lifetime()).expect("open instance");
            let mut edit = store.edit_server(&mut dir, pin);
            assert!(edit.remove(dragon, RemovalReason::Killed).is_some());
            assert!(edit.base(dragon).is_none());
            assert_eq!(edit.directory().len(), 9);
            assert_eq!(lives.close(instance), Err(CloseRefused::Busy { pins: 1 }));
        }
        assert_unwound(&lives, &store);
        assert!(store.base(dragon).expect("restored").removal().is_none());
        assert_eq!(dir.len(), 9);
        assert_eq!(dir.route(dragon_id), Some(instance));
        assert!(store.resolve_in(instance, dragon_id).is_some());

        {
            let pin = lives.pin(store.lifetime()).expect("open instance");
            let mut root = store.edit_server(&mut dir, pin);
            {
                let mut child = root.nested();
                assert!(child.remove(dragon, RemovalReason::Killed).is_some());
                assert!(matches!(child.commit(), Some(CommitOutcome::Nested)));
            }
            assert_eq!(root.directory().len(), 9);
            assert!(matches!(root.commit(), Some(CommitOutcome::Root)));
        }
        assert_unwound(&lives, &store);
        assert!(store.is_empty());
        assert!(dir.is_empty());
        assert_eq!(dir.route(dragon_id), None);
        assert_eq!(store.resolve_in(instance, dragon_id), None);
        assert_eq!(store.directory().by_uuid(dragon_uuid), None);
        for &part_id in &part_ids {
            assert_eq!(dir.route(part_id), None);
            assert_eq!(store.resolve_in(instance, part_id), None);
        }
        assert_eq!(lives.close(instance).map(|l| l.instance), Ok(instance));
    }

    #[test]
    fn p7_server_edit_pin_outlives_nested_scopes_until_consumed_or_dropped() {
        let (mut lives, mut store) = open_store();
        let mut dir = ServerDirectory::default();
        let instance = store.instance();
        let pos = Vec3::new(1.0, 64.0, 1.0);

        {
            let pin = lives.pin(store.lifetime()).expect("open instance");
            let mut edit = store.edit_server(&mut dir, pin);
            assert_eq!(edit.journal_depth(), 1);
            assert!(edit.commit_scope().is_none());
            assert!(!edit.abort_scope());
            assert_eq!(edit.journal_depth(), 1);
            assert_eq!(lives.close(instance), Err(CloseRefused::Busy { pins: 1 }));

            edit.begin_scope();
            assert_eq!(edit.journal_depth(), 2);
            let nested_key = edit
                .spawn(body(1, 1, pos), ColdBase::new(), bounds_at(pos), false)
                .expect("nested spawn");
            assert!(matches!(edit.commit_scope(), Some(CommitOutcome::Nested)));
            assert_eq!(edit.journal_depth(), 1);
            assert!(edit.commit_scope().is_none());
            assert!(!edit.abort_scope());
            assert_eq!(lives.close(instance), Err(CloseRefused::Busy { pins: 1 }));

            edit.begin_scope();
            assert!(edit.remove(nested_key, RemovalReason::Killed).is_some());
            assert!(edit.abort_scope());
            assert_eq!(edit.journal_depth(), 1);
            assert!(!edit.abort_scope());
            assert_eq!(lives.close(instance), Err(CloseRefused::Busy { pins: 1 }));
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
        }
        assert_eq!(lives.pins(instance), Some(0));
        assert_eq!(store.len(), 1);

        {
            let pin = lives.pin(store.lifetime()).expect("open instance");
            let mut edit = store.edit_server_direct(&mut dir, pin);
            assert_eq!(edit.journal_depth(), 0);
            assert!(edit.commit_scope().is_none());
            assert!(!edit.abort_scope());
            assert_eq!(lives.close(instance), Err(CloseRefused::Busy { pins: 1 }));

            assert_eq!(edit.begin_scope(), 1);
            edit.spawn(body(2, 2, pos), ColdBase::new(), bounds_at(pos), false)
                .expect("direct scoped spawn");
            assert!(matches!(edit.commit_scope(), Some(CommitOutcome::Root)));
            assert_eq!(edit.journal_depth(), 0);
            assert_eq!(lives.close(instance), Err(CloseRefused::Busy { pins: 1 }));

            assert_eq!(edit.begin_scope(), 1);
            edit.spawn(body(3, 3, pos), ColdBase::new(), bounds_at(pos), false)
                .expect("aborted direct scoped spawn");
            assert!(edit.abort_scope());
            assert_eq!(edit.journal_depth(), 0);
            assert_eq!(lives.close(instance), Err(CloseRefused::Busy { pins: 1 }));
            drop(edit);
        }
        assert_eq!(lives.pins(instance), Some(0));
        assert_eq!(store.len(), 2);
        assert_eq!(dir.route(eid(3)), None);

        {
            let pin = lives.pin(store.lifetime()).expect("open instance");
            let mut edit = store.edit_server(&mut dir, pin);
            edit.spawn(body(4, 4, pos), ColdBase::new(), bounds_at(pos), false)
                .expect("dropped root spawn");
            assert!(!edit.abort_scope());
            assert_eq!(lives.close(instance), Err(CloseRefused::Busy { pins: 1 }));
            drop(edit);
        }
        assert_unwound(&lives, &store);
        assert_eq!(dir.route(eid(4)), None);
        assert_eq!(lives.close(instance).map(|l| l.instance), Ok(instance));
    }

    #[test]
    fn route_unwind_never_retires_successor() {
        let mut lives = LevelLives::default();
        let mut store_a = Store::new(lives.open(LevelKey::OVERWORLD));
        let mut store_b = Store::new(lives.open(LevelKey::NETHER));
        let inst_a = store_a.instance();
        let inst_b = store_b.instance();
        let mut dir = ServerDirectory::default();
        let pos = Vec3::new(1.0, 64.0, 1.0);

        let key_a = {
            let pin = lives.pin(store_a.lifetime()).expect("open a");
            let mut edit = store_a.edit_server(&mut dir, pin);
            let k = edit
                .spawn(body(10, 10, pos), ColdBase::new(), bounds_at(pos), false)
                .expect("spawn in a");
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
            k
        };
        assert_eq!(dir.route(eid(10)), Some(inst_a));

        {
            let pin = lives.pin(store_a.lifetime()).expect("open a");
            let mut edit = store_a.edit_server(&mut dir, pin);
            assert!(edit.remove(key_a, RemovalReason::Discarded).is_some());
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
        }
        assert_eq!(dir.route(eid(10)), None);

        {
            let pin = lives.pin(store_b.lifetime()).expect("open b");
            let mut edit = store_b.edit_server(&mut dir, pin);
            edit.spawn(body(10, 110, pos), ColdBase::new(), bounds_at(pos), false)
                .expect("successor spawn in b");
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
        }
        assert_eq!(dir.route(eid(10)), Some(inst_b));

        {
            let pin = lives.pin(store_a.lifetime()).expect("open a");
            let mut edit = store_a.edit_server(&mut dir, pin);
            let clash = edit.spawn(body(10, 210, pos), ColdBase::new(), bounds_at(pos), false);
            assert_eq!(
                clash,
                Err(ServerClash::Routed {
                    id: eid(10),
                    level: inst_b,
                })
            );
            let dragon_clash = edit.spawn_with_body_and_parts(
                body_of(20, vt::ENDER_DRAGON, pos),
                ColdBase::new(),
                bounds_at(pos),
                FamilyBody::for_kind(vt::ENDER_DRAGON),
                &[eid(21), eid(10), eid(22)],
                false,
            );
            assert_eq!(
                dragon_clash,
                Err(ServerClash::Routed {
                    id: eid(10),
                    level: inst_b,
                })
            );
            let temp = edit
                .spawn(body(30, 30, pos), ColdBase::new(), bounds_at(pos), false)
                .expect("temp spawn in a");
            assert_eq!(edit.directory().route(eid(30)), Some(inst_a));
            assert!(edit.remove(temp, RemovalReason::Killed).is_some());
            assert!(edit.abort());
        }
        assert_eq!(dir.route(eid(10)), Some(inst_b));
        assert_eq!(dir.route(eid(20)), None);
        assert_eq!(dir.route(eid(21)), None);
        assert_eq!(dir.route(eid(22)), None);
        assert_eq!(dir.route(eid(30)), None);
        assert_eq!(dir.len(), 1);

        {
            let pin = lives.pin(store_a.lifetime()).expect("open a");
            let mut edit = store_a.edit_server(&mut dir, pin);
            let kept = edit
                .spawn(body(31, 31, pos), ColdBase::new(), bounds_at(pos), false)
                .expect("spawn in a");
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
            let pin2 = lives.pin(store_a.lifetime()).expect("open a");
            let mut edit2 = store_a.edit_server(&mut dir, pin2);
            assert!(edit2.remove(kept, RemovalReason::Killed).is_some());
            assert!(edit2.abort());
        }
        assert_eq!(dir.route(eid(31)), Some(inst_a));
        assert_eq!(dir.retire_level(inst_a), 1);
        assert_eq!(dir.route(eid(31)), None);
        assert_eq!(dir.route(eid(10)), Some(inst_b));
    }

    #[test]
    fn dragon_part_order_after_middle_remove_and_abort() {
        let mut h = Harness::new();
        let pos = Vec3::new(10.0, 64.0, 10.0);
        let query_box = Aabb::new(Vec3::new(0.0, 60.0, 0.0), Vec3::new(20.0, 75.0, 20.0));
        let part_box = |offset: f64| {
            Aabb::new(
                Vec3::new(10.0 + offset, 64.0, 10.0),
                Vec3::new(11.0 + offset, 65.0, 11.0),
            )
        };

        let (d1, d2, d3) = {
            let mut edit = h.scoped();
            let d1 = edit
                .spawn_with_body_and_parts(
                    body_of(100, vt::ENDER_DRAGON, pos),
                    ColdBase::new(),
                    bounds_at(pos),
                    FamilyBody::for_kind(vt::ENDER_DRAGON),
                    &[eid(101), eid(102)],
                    true,
                )
                .expect("d1");
            let d2 = edit
                .spawn_with_body_and_parts(
                    body_of(200, vt::ENDER_DRAGON, pos),
                    ColdBase::new(),
                    bounds_at(pos),
                    FamilyBody::for_kind(vt::ENDER_DRAGON),
                    &[eid(201), eid(202)],
                    true,
                )
                .expect("d2");
            let d3 = edit
                .spawn_with_body_and_parts(
                    body_of(300, vt::ENDER_DRAGON, pos),
                    ColdBase::new(),
                    bounds_at(pos),
                    FamilyBody::for_kind(vt::ENDER_DRAGON),
                    &[eid(301), eid(302)],
                    true,
                )
                .expect("d3");
            for (i, d) in [d1, d2, d3].into_iter().enumerate() {
                assert!(edit.set_dragon_part_bounds(d, 0, part_box((i * 2) as f64)));
                assert!(edit.set_dragon_part_bounds(d, 1, part_box((i * 2 + 1) as f64)));
            }
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
            (d1, d2, d3)
        };

        let collect_part_ids = |store: &Store| -> Vec<EntityId> {
            store.dragon_parts().iter().map(|p| p.part_id).collect()
        };
        assert_eq!(
            collect_part_ids(&h.store),
            vec![eid(101), eid(102), eid(201), eid(202), eid(301), eid(302)]
        );
        let d2_part0_box = h.store.part(eid(201)).expect("d2 part 0").bounds;
        assert_eq!(d2_part0_box, part_box(2.0));

        {
            let far = Aabb::new(Vec3::new(500.0, 64.0, 500.0), Vec3::new(501.0, 65.0, 501.0));
            let mut edit = h.scoped();
            assert!(edit.set_dragon_part_bounds(d2, 0, far));
            assert_eq!(edit.part(eid(201)).expect("updated").bounds, far);
            assert!(edit.abort());
        }
        assert_eq!(
            h.store.part(eid(201)).expect("restored").bounds,
            d2_part0_box
        );

        {
            let mut edit = h.scoped();
            assert!(edit.remove(d2, RemovalReason::Killed).is_some());
            assert!(edit.part(eid(201)).is_none());
            assert!(edit.parts_of(d2).next().is_none());
            let mut untyped_parts = Vec::new();
            visit_store(
                edit.view(),
                query_box,
                QueryRoute::Untyped { except: None },
                |hit| {
                    if let QueryHit::Part { part_id, .. } = hit {
                        untyped_parts.push(part_id);
                    }
                    QueryControl::Continue
                },
            );
            assert_eq!(untyped_parts, vec![eid(101), eid(102), eid(301), eid(302)]);
            assert!(edit.abort());
        }
        assert_eq!(
            collect_part_ids(&h.store),
            vec![eid(101), eid(102), eid(201), eid(202), eid(301), eid(302)]
        );
        assert_eq!(
            h.store.part(eid(201)).expect("d2 part 0 back").bounds,
            d2_part0_box
        );

        {
            let mut edit = h.scoped();
            assert!(edit.remove(d2, RemovalReason::Killed).is_some());
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
        }
        assert_eq!(
            collect_part_ids(&h.store),
            vec![eid(101), eid(102), eid(301), eid(302)]
        );
        assert_eq!(
            h.store.parts_of(d1).map(|p| p.part_id).collect::<Vec<_>>(),
            vec![eid(101), eid(102)]
        );
        assert_eq!(
            h.store.parts_of(d3).map(|p| p.part_id).collect::<Vec<_>>(),
            vec![eid(301), eid(302)]
        );

        let mut untyped_parts = Vec::new();
        visit_store(
            h.store.view(),
            query_box,
            QueryRoute::Untyped { except: None },
            |hit| {
                if let QueryHit::Part { part_id, .. } = hit {
                    untyped_parts.push(part_id);
                }
                QueryControl::Continue
            },
        );
        assert_eq!(untyped_parts, vec![eid(101), eid(102), eid(301), eid(302)]);

        let mut typed_parts = Vec::new();
        visit_store(
            h.store.view(),
            query_box,
            QueryRoute::Typed {
                test: &AnyKind,
                max: 0,
            },
            |hit| {
                if let QueryHit::Part { part_id, .. } = hit {
                    typed_parts.push(part_id);
                }
                QueryControl::Continue
            },
        );
        assert_eq!(typed_parts, vec![eid(101), eid(102), eid(301), eid(302)]);
    }

    #[test]
    fn server_clash_routed_and_duplicate_id_validation() {
        let mut lives = LevelLives::default();
        let mut store_a = Store::new(lives.open(LevelKey::OVERWORLD));
        let mut store_b = Store::new(lives.open(LevelKey::NETHER));
        let inst_b = store_b.instance();
        let mut dir = ServerDirectory::default();
        let pos = Vec3::new(1.0, 64.0, 1.0);

        {
            let pin = lives.pin(store_b.lifetime()).expect("open b");
            let mut edit = store_b.edit_server(&mut dir, pin);
            edit.spawn(body(50, 50, pos), ColdBase::new(), bounds_at(pos), false)
                .expect("spawn in b");
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
        }

        {
            let pin = lives.pin(store_a.lifetime()).expect("open a");
            let mut edit = store_a.edit_server(&mut dir, pin);
            assert_eq!(
                edit.spawn(body(50, 150, pos), ColdBase::new(), bounds_at(pos), false),
                Err(ServerClash::Routed {
                    id: eid(50),
                    level: inst_b,
                })
            );
            assert_eq!(
                edit.spawn_with_body_and_parts(
                    body_of(60, vt::ENDER_DRAGON, pos),
                    ColdBase::new(),
                    bounds_at(pos),
                    FamilyBody::for_kind(vt::ENDER_DRAGON),
                    &[eid(61), eid(50), eid(62)],
                    false,
                ),
                Err(ServerClash::Routed {
                    id: eid(50),
                    level: inst_b,
                })
            );
            assert_eq!(
                edit.spawn_with_body_and_parts(
                    body_of(70, vt::ENDER_DRAGON, pos),
                    ColdBase::new(),
                    bounds_at(pos),
                    FamilyBody::for_kind(vt::ENDER_DRAGON),
                    &[eid(71), eid(70)],
                    false,
                ),
                Err(ServerClash::DuplicateId(eid(70)))
            );
            assert_eq!(
                edit.spawn_with_body_and_parts(
                    body_of(70, vt::ENDER_DRAGON, pos),
                    ColdBase::new(),
                    bounds_at(pos),
                    FamilyBody::for_kind(vt::ENDER_DRAGON),
                    &[eid(71), eid(72), eid(71)],
                    false,
                ),
                Err(ServerClash::DuplicateId(eid(71)))
            );
            let too_many: Vec<EntityId> = (1000..1257).map(eid).collect();
            assert_eq!(
                edit.spawn_with_body_and_parts(
                    body_of(80, vt::ENDER_DRAGON, pos),
                    ColdBase::new(),
                    bounds_at(pos),
                    FamilyBody::for_kind(vt::ENDER_DRAGON),
                    &too_many,
                    false,
                ),
                Err(ServerClash::TooManyParts)
            );
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
        }

        assert!(store_a.is_empty());
        assert_eq!(dir.len(), 1);
        assert_eq!(dir.route(eid(50)), Some(inst_b));
        for leaked in [60, 61, 62, 70, 71, 72, 80, 1000] {
            assert_eq!(dir.route(eid(leaked)), None);
        }
    }

    #[test]
    fn runtime_bits_sync_ack_and_journal_unwind() {
        let mut h = Harness::new();
        let pos = Vec3::new(1.0, 64.0, 1.0);
        let key = h.spawn_kind(1, vt::ZOMBIE, pos);

        assert_eq!(h.store.runtime(key), Some(RuntimeBits::default()));
        assert_eq!(h.store.sync(key), Some(SyncBits::EMPTY));
        assert_eq!(h.store.life(key), Some(0));

        {
            let mut edit = h.scoped();
            assert!(edit.request_sync(key, SyncBits::NEEDS));
            assert!(edit.request_sync(key, SyncBits::POSITION));
            assert_eq!(edit.sync(key), Some(SyncBits::NEEDS | SyncBits::POSITION));
            assert!(edit.set_life_bits(key, RuntimeBits::TRANSIENT | RuntimeBits::LIVE_SEEN));
            assert_eq!(
                edit.life(key),
                Some(RuntimeBits::TRANSIENT | RuntimeBits::LIVE_SEEN)
            );
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
        }

        {
            let mut edit = h.scoped();
            assert!(edit.request_sync(key, SyncBits::VELOCITY));
            assert!(edit.set_life_bits(key, RuntimeBits::PREPARING));
            assert!(edit.clear_life_bits(key, RuntimeBits::TRANSIENT));
            assert_eq!(edit.sync(key), Some(SyncBits::ALL));
            assert_eq!(
                edit.life(key),
                Some(RuntimeBits::LIVE_SEEN | RuntimeBits::PREPARING)
            );
            assert!(edit.abort());
        }
        assert_eq!(
            h.store.sync(key),
            Some(SyncBits::NEEDS | SyncBits::POSITION)
        );
        assert_eq!(
            h.store.life(key),
            Some(RuntimeBits::TRANSIENT | RuntimeBits::LIVE_SEEN)
        );

        {
            let rest = h.store.level_at_rest().expect("at rest");
            assert!(h.store.ack_sync(&rest, key, SyncBits::NEEDS));
        }
        assert_eq!(h.store.sync(key), Some(SyncBits::POSITION));

        {
            let mut edit = h.scoped();
            assert!(edit.request_sync(key, SyncBits::VELOCITY));
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
        }
        {
            let rest = h.store.level_at_rest().expect("at rest");
            let (_, _, mut read) = h.store.split_for_k9_pass(&rest);
            assert_eq!(
                read.sync(key),
                Some(SyncBits::POSITION | SyncBits::VELOCITY)
            );
            assert_eq!(
                read.life(key),
                Some(RuntimeBits::TRANSIENT | RuntimeBits::LIVE_SEEN)
            );
            assert!(read.ack_sync(key, SyncBits::POSITION));
            assert_eq!(read.sync(key), Some(SyncBits::VELOCITY));
        }
        assert_eq!(h.store.sync(key), Some(SyncBits::VELOCITY));
    }

    #[test]
    fn raw_nbt_discriminator_preserves_tag_and_unwinds() {
        let mut h = Harness::new();
        let pos = Vec3::new(1.0, 64.0, 1.0);
        let initial_unknown = vec![
            (String::new(), Tag::Int(99)),
            ("custom".to_string(), Tag::Byte(2)),
        ];
        let key = {
            let mut cold = ColdBase::new();
            cold.unknown_nbt = initial_unknown.clone();
            let mut edit = h.scoped();
            let k = edit
                .spawn(body(1, 1, pos), cold, bounds_at(pos), false)
                .expect("spawn");
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
            k
        };

        assert_eq!(h.store.raw(key), None);
        assert_eq!(
            h.store.cold(key).expect("cold").unknown_nbt,
            initial_unknown
        );

        {
            let mut edit = h.scoped();
            assert_eq!(edit.replace_raw(key, None), None);
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
        }
        assert_eq!(h.store.raw(key), None);
        assert_eq!(
            h.store.cold(key).expect("cold").unknown_nbt,
            initial_unknown
        );

        {
            let mut edit = h.scoped();
            assert_eq!(edit.replace_raw(key, Some(Tag::Int(7))), None);
            assert_eq!(edit.raw(key), Some(&Tag::Int(7)));
            assert!(edit.abort());
        }
        assert_eq!(h.store.raw(key), None);
        assert_eq!(
            h.store.life(key).expect("life") & RuntimeBits::RAW_PRESENT,
            0
        );
        assert_eq!(
            h.store.cold(key).expect("cold").unknown_nbt,
            initial_unknown
        );

        {
            let mut edit = h.scoped();
            assert_eq!(edit.replace_raw(key, Some(Tag::Int(7))), None);
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
        }
        assert_eq!(h.store.raw(key), Some(&Tag::Int(7)));
        assert_ne!(
            h.store.life(key).expect("life") & RuntimeBits::RAW_PRESENT,
            0
        );

        {
            let mut edit = h.scoped();
            let prev = edit.mutate_raw(key, |slot| slot.replace(Tag::Int(42)));
            assert_eq!(prev, Some(Some(Tag::Int(7))));
            assert_eq!(edit.raw(key), Some(&Tag::Int(42)));
            assert!(edit.abort());
        }
        assert_eq!(h.store.raw(key), Some(&Tag::Int(7)));

        {
            let mut edit = h.scoped();
            assert_eq!(edit.replace_raw(key, None), Some(Tag::Int(7)));
            assert!(matches!(edit.commit(), Some(CommitOutcome::Root)));
        }
        assert_eq!(h.store.raw(key), None);
        assert_eq!(
            h.store.life(key).expect("life") & RuntimeBits::RAW_PRESENT,
            0
        );
    }
}
