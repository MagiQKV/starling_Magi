//! P1 and PR-3 core: handle, record, owner, directory, kind-family and tag-set invariants.
#[cfg(test)]
mod tests {
    use crate::lan::PlayerKey;
    use crate::lan::player_record::{BodyGuard, PlayerBody, PlayerRecordMint};
    use crate::store::base::{DEFAULT_MAX_AIR, EntityBase, u128_to_uuid};
    use crate::store::classes_generated::{FAMILY_OF, KIND_COUNT, KINDS, kind_spec};
    use crate::store::cold::ColdBase;
    use crate::store::entity_store::{EntityStore, FamilyBody, ServerEdit};
    use crate::store::family::Family;
    use crate::store::key::EntityKey;
    use crate::store::level_lifetime::{
        CloseRefused, LevelInstance, LevelLifetime, LevelLives, LevelRegistryPin, PinMiss,
    };
    use crate::store::occupant::ServerOccupant;
    use crate::store::owner::{
        DirectoryClash, DirectoryEntry, DirectoryRow, EntityDirectory, EntityOwner, OwnerHit,
        OwnerLookup, PartAlias, ServerClash, ServerDirectory, ServerTarget,
    };
    use crate::store::tags::{BodyUndoTags, LiveTagsMut, MAX_ENTITY_TAGS, TagSet, TagUndoSlot};
    use mod_api::__private::entity_types as vt;
    use mod_api::{
        EntityId, EntityRef, Incarnation, PlayerBodyRef, PlayerRecord, PlayerRef, ReplicaSerial,
        WorldEpoch,
    };
    use std::collections::HashSet;
    use std::num::NonZeroU32;
    use sunrise_core::LevelKey;
    use sunrise_core::geometry::{Aabb, Vec3};
    use sunrise_core::java_hash_map::JavaKey;
    use sunrise_core::nbt::JavaString;

    const UUID: u128 = 0x1234_5678_9abc_def0_1234_5678_9abc_def0;

    fn key(index: u32, generation: u32) -> PlayerKey {
        PlayerKey::from_parts(index, NonZeroU32::new(generation).unwrap())
    }

    fn id(raw: u32) -> EntityId {
        EntityId::new(raw).unwrap()
    }

    fn inc(raw: u64) -> Incarnation {
        Incarnation::new(raw).unwrap()
    }

    fn slot(slot: u32, generation: u32) -> ServerOccupant {
        ServerOccupant::Entity(EntityKey::from_parts(slot, generation))
    }

    fn js(text: &str) -> JavaString {
        JavaString::from(text)
    }

    fn order(set: &TagSet) -> Vec<String> {
        set.iter().map(JavaString::to_string_lossy).collect()
    }

    #[test]
    fn identity_tokens_refuse_zero_and_round_trip() {
        assert!(EntityId::new(0).is_none());
        assert!(EntityId::try_from(0u32).is_err());
        assert!(Incarnation::new(0).is_none());
        assert!(PlayerRecord::new(0).is_none());
        assert!(ReplicaSerial::new(0).is_none());
        assert_eq!(EntityId::from_wire(0), None);
        assert_eq!(EntityId::from_wire(7), Some(id(7)));
        assert_eq!(id(7).wire(), 7);
        assert_eq!(u32::from(id(7)), 7);
        let high = EntityId::from_wire(i32::MIN + 7).expect("a high-bit wire id is valid");
        assert_eq!(high.wire(), i32::MIN + 7);
        assert_eq!(high.get(), (i32::MIN + 7) as u32);
        assert_eq!(EntityId::from_wire(high.wire()), Some(high));
        assert_eq!(EntityId::from_wire(-1).map(EntityId::wire), Some(-1));
        assert_eq!(
            EntityId::from_wire(i32::MIN).map(EntityId::wire),
            Some(i32::MIN)
        );
        assert_eq!(
            EntityRef::new(WorldEpoch::new(1), high, inc(1)).wire_id(),
            i32::MIN + 7
        );
        assert_eq!(Incarnation::ENTITY.get(), 1);
        assert_eq!(ReplicaSerial::FIRST.next().unwrap().get(), 2);
        assert_eq!(ReplicaSerial::new(u64::MAX).unwrap().next(), None);
    }

    #[test]
    fn entity_ref_is_exact_to_epoch_id_and_incarnation() {
        let epoch = WorldEpoch::new(1);
        let a = EntityRef::new(epoch, id(5), inc(1));
        assert_eq!(a, EntityRef::new(epoch, id(5), inc(1)));
        assert_ne!(a, EntityRef::new(epoch, id(5), inc(2)));
        assert_ne!(a, EntityRef::new(epoch, id(6), inc(1)));
        assert_ne!(a, EntityRef::new(WorldEpoch::new(2), id(5), inc(1)));
        assert_eq!(
            (a.wire_id(), a.id(), a.incarnation(), a.epoch()),
            (5, id(5), inc(1), epoch)
        );
    }

    #[test]
    fn player_ref_names_the_record_and_ignores_the_cached_uuid() {
        let epoch = WorldEpoch::new(1);
        let record = PlayerRecordMint::mint(key(3, 1));
        let a = PlayerRef::new(epoch, record, 1);
        let b = PlayerRef::new(epoch, record, 2);
        assert_eq!(a, b);
        assert_eq!([a, b].into_iter().collect::<HashSet<_>>().len(), 1);
        assert_eq!((a.uuid(), a.record(), a.epoch()), (1, record, epoch));
        assert_ne!(a, PlayerRef::new(WorldEpoch::new(2), record, 1));
    }

    #[test]
    fn respawn_stales_the_body_ref_but_not_the_player_ref() {
        let epoch = WorldEpoch::new(1);
        let record = PlayerRecordMint::mint(key(3, 1));
        let player = PlayerRef::new(epoch, record, UUID);
        let first = PlayerBodyRef::new(player, id(9), inc(1));
        let second = PlayerBodyRef::new(player, id(9), inc(2));
        assert_ne!(first, second);
        assert_eq!(first.entity(), EntityRef::new(epoch, id(9), inc(1)));
        assert_ne!(first.entity(), second.entity());
        assert_eq!(
            (first.record(), second.record()),
            (player.record(), player.record())
        );
        assert_eq!(first.epoch(), epoch);
        assert_eq!((first.player(), second.player()), (player, player));
        assert_eq!((first.player().uuid(), first.uuid()), (UUID, UUID));
        assert_eq!(first.player().record(), record);
        assert_eq!((first.id(), first.incarnation()), (id(9), inc(1)));
    }

    #[test]
    fn two_live_records_with_one_uuid_stay_distinct() {
        let epoch = WorldEpoch::new(1);
        let (k0, k1) = (key(0, 1), key(1, 1));
        let (r0, r1) = (PlayerRecordMint::mint(k0), PlayerRecordMint::mint(k1));
        let (a, b) = (
            PlayerRef::new(epoch, r0, UUID),
            PlayerRef::new(epoch, r1, UUID),
        );
        assert_ne!(a, b);
        assert_eq!(a.uuid(), b.uuid());
        assert_eq!([a, b].into_iter().collect::<HashSet<_>>().len(), 2);
        assert!(PlayerRecordMint::is_current(r0, k0));
        assert!(!PlayerRecordMint::is_current(r0, k1));
        assert!(PlayerRecordMint::is_current(r1, k1));
        assert_eq!(PlayerRecordMint::key_of(r0), Some(k0));
        assert_eq!(PlayerRecordMint::key_of(r1), Some(k1));
    }

    #[test]
    fn a_player_ref_retained_across_reconnect_is_stale() {
        let epoch = WorldEpoch::new(1);
        let before = key(2, 1);
        let retained = PlayerRef::new(epoch, PlayerRecordMint::mint(before), UUID);
        assert!(PlayerRecordMint::is_current(retained.record(), before));
        let generation = PlayerRecordMint::next_generation(before.generation()).unwrap();
        assert_eq!(generation.get(), 2);
        let after = PlayerKey::from_parts(before.index(), generation);
        let fresh = PlayerRef::new(epoch, PlayerRecordMint::mint(after), UUID);
        assert!(!PlayerRecordMint::is_current(retained.record(), after));
        assert!(PlayerRecordMint::is_current(fresh.record(), after));
        assert_ne!(retained, fresh);
        assert_eq!(retained.uuid(), fresh.uuid());
        assert_eq!(PlayerRecordMint::next_generation(NonZeroU32::MAX), None);
    }

    #[test]
    fn a_token_no_mint_produced_has_no_key() {
        assert_eq!(
            PlayerRecordMint::key_of(PlayerRecord::new(5).unwrap()),
            None
        );
        let guard = BodyGuard::FIRST;
        assert_eq!(BodyGuard::new(0), None);
        assert_eq!(guard.next(), BodyGuard::new(2));
        assert_ne!(
            PlayerBody {
                key: key(1, 1),
                guard
            },
            PlayerBody {
                key: key(1, 1),
                guard: guard.next().unwrap()
            }
        );
    }

    struct Lookup {
        holds: bool,
        mint: Option<OwnerHit>,
    }

    impl OwnerLookup for Lookup {
        fn still_holds(&self, _hit: OwnerHit) -> bool {
            self.holds
        }

        fn mint_by_uuid(&self, level: LevelInstance, uuid: u128) -> Option<OwnerHit> {
            self.mint.filter(|hit| uuid == UUID && hit.level == level)
        }
    }

    #[test]
    fn an_owner_resolves_a_player_and_an_entity_through_one_uuid() {
        let mut lives = LevelLives::default();
        let level = lives.open(LevelKey::OVERWORLD).instance;
        let entity_hit = OwnerHit {
            at: slot(4, 1),
            id: id(40),
            level,
        };
        let body = PlayerBody {
            key: key(0, 1),
            guard: BodyGuard::FIRST,
        };
        let player_hit = OwnerHit {
            at: ServerOccupant::Player(body),
            id: id(41),
            level,
        };
        let mut owner = EntityOwner::new(UUID);
        assert_eq!((owner.uuid(), owner.cached()), (UUID, None));
        assert_eq!(
            owner.resolve(
                &Lookup {
                    holds: false,
                    mint: Some(entity_hit)
                },
                level
            ),
            Some(entity_hit)
        );
        assert_eq!(owner.cached(), Some(entity_hit));
        assert_eq!(
            owner.resolve(
                &Lookup {
                    holds: true,
                    mint: None
                },
                level
            ),
            Some(entity_hit)
        );
        assert_eq!(
            owner.resolve(
                &Lookup {
                    holds: false,
                    mint: Some(player_hit)
                },
                level
            ),
            Some(player_hit)
        );
        assert_eq!(owner.cached().and_then(|hit| hit.at.player()), Some(body));
        assert_eq!(
            owner.resolve(
                &Lookup {
                    holds: false,
                    mint: None
                },
                level
            ),
            None
        );
        assert_eq!(owner.cached(), None);
    }

    #[test]
    fn an_owner_hit_cached_in_a_closed_instance_is_never_reused_by_the_reopened_one() {
        let mut lives = LevelLives::default();
        let old = lives.open(LevelKey::NETHER);
        assert_eq!(lives.close(old.instance), Ok(old));
        let reopened = lives.open(LevelKey::NETHER);
        assert_eq!(old.key, reopened.key);
        assert_ne!(old.instance, reopened.instance);
        let stale = OwnerHit {
            at: slot(4, 1),
            id: id(40),
            level: old.instance,
        };
        let fresh = OwnerHit {
            at: slot(7, 1),
            id: id(70),
            level: reopened.instance,
        };
        let mut owner = EntityOwner::new(UUID);
        let lookup = Lookup {
            holds: true,
            mint: Some(stale),
        };
        assert_eq!(owner.resolve(&lookup, old.instance), Some(stale));
        assert_eq!(owner.resolve(&lookup, old.instance), Some(stale));
        assert_eq!(owner.resolve(&lookup, reopened.instance), None);
        assert_eq!(owner.cached(), None);
        let lookup = Lookup {
            holds: true,
            mint: Some(fresh),
        };
        assert_eq!(owner.resolve(&lookup, reopened.instance), Some(fresh));
        assert_eq!(owner.resolve(&lookup, old.instance), None);
    }

    fn base_of(raw: u32, uuid: u128, kind: mod_api::EntityTypeKey) -> EntityBase {
        EntityBase::new(
            id(raw),
            kind,
            u128_to_uuid(uuid),
            Vec3::ZERO,
            DEFAULT_MAX_AIR,
        )
    }

    fn unit_bounds() -> Aabb {
        Aabb::new(Vec3::ZERO, Vec3::new(1.0, 1.0, 1.0))
    }

    #[test]
    fn the_server_directory_binds_ids_and_part_aliases_to_the_exact_level_instance() {
        let mut lives = LevelLives::default();
        let overworld_life = lives.open(LevelKey::OVERWORLD);
        let nether_life = lives.open(LevelKey::NETHER);
        let overworld = overworld_life.instance;
        let nether = nether_life.instance;
        assert_ne!(overworld, nether);
        let mut overworld_store = EntityStore::<ServerOccupant>::new(overworld_life);
        let mut nether_store = EntityStore::<ServerOccupant>::new(nether_life);
        let mut dir = ServerDirectory::default();
        assert!(dir.is_empty());

        let dragon_key = {
            let pin = lives.pin(nether_life).expect("nether open");
            let mut edit = ServerEdit::open(&mut nether_store, &mut dir, pin);
            let key = edit
                .spawn_with_body_and_parts(
                    base_of(1, 10, vt::ENDER_DRAGON),
                    ColdBase::new(),
                    unit_bounds(),
                    FamilyBody::for_kind(vt::ENDER_DRAGON),
                    &[id(9)],
                    true,
                )
                .expect("dragon with part");
            edit.commit().expect("commit");
            key
        };
        let dragon_occ = ServerOccupant::Entity(dragon_key);
        let entry = DirectoryEntry {
            level: nether,
            occupant: dragon_occ,
        };
        let alias = PartAlias {
            level: nether,
            dragon: id(1),
            dragon_occupant: dragon_occ,
            part: 0,
        };
        assert_eq!(dir.route(id(1)), Some(nether));
        assert_eq!(dir.route(id(9)), Some(nether));
        assert_eq!(
            nether_store.resolve_in(nether, id(1)),
            Some(ServerTarget::Entity(entry))
        );
        assert_eq!(nether_store.resolve_in(overworld, id(1)), None);
        assert_eq!(
            nether_store.resolve_in(nether, id(9)),
            Some(ServerTarget::Part(alias))
        );
        assert_eq!(overworld_store.resolve_in(overworld, id(9)), None);

        {
            let pin = lives.pin(overworld_life).expect("overworld open");
            let mut edit = ServerEdit::open(&mut overworld_store, &mut dir, pin);
            assert_eq!(
                edit.spawn(
                    base_of(1, 11, vt::ZOMBIE),
                    ColdBase::new(),
                    unit_bounds(),
                    false
                ),
                Err(ServerClash::Routed {
                    id: id(1),
                    level: nether,
                })
            );
            assert_eq!(edit.view().directory().by_uuid(11), None);
            assert_eq!(
                edit.spawn(
                    base_of(9, 90, vt::ZOMBIE),
                    ColdBase::new(),
                    unit_bounds(),
                    false
                ),
                Err(ServerClash::Routed {
                    id: id(9),
                    level: nether,
                })
            );
            let overworld_key = edit
                .spawn(
                    base_of(2, 10, vt::ZOMBIE),
                    ColdBase::new(),
                    unit_bounds(),
                    false,
                )
                .expect("same uuid in another level");
            assert_eq!(
                edit.view().directory().by_uuid(10),
                Some(ServerOccupant::Entity(overworld_key))
            );
            edit.commit().expect("commit");
        }
        assert_eq!(nether_store.directory().by_uuid(10), Some(dragon_occ));

        {
            let pin = lives.pin(nether_life).expect("nether open");
            let mut edit = ServerEdit::open(&mut nether_store, &mut dir, pin);
            assert_eq!(
                edit.spawn(
                    base_of(3, 10, vt::ZOMBIE),
                    ColdBase::new(),
                    unit_bounds(),
                    false
                ),
                Err(ServerClash::Uuid(dragon_occ))
            );
            assert_eq!(edit.directory().route(id(3)), None);
            edit.commit().expect("commit");
        }

        assert_eq!(dir.len(), 3);
        assert_eq!(dir.retire_level(nether), 2);
        assert_eq!(dir.routes().count(), 1);
        assert_eq!(dir.route(id(1)), None);
        assert_eq!(dir.route(id(9)), None);
        assert_eq!(dir.route(id(2)), Some(overworld));
    }

    #[test]
    fn a_reopened_level_never_resolves_an_id_through_its_closed_instance() {
        let mut lives = LevelLives::default();
        let old = lives.open(LevelKey::NETHER);
        let pin = lives.pin(old).expect("the instance is open");
        assert_eq!(lives.pins(old.instance), Some(1));
        assert_eq!(
            lives.close(old.instance),
            Err(CloseRefused::Busy { pins: 1 })
        );
        assert!(lives.is_open(old.instance));
        drop(pin);
        assert_eq!(lives.pins(old.instance), Some(0));

        let mut dir = ServerDirectory::default();
        let mut old_store = EntityStore::<ServerOccupant>::new(old);
        {
            let pin = lives.pin(old).expect("open");
            let mut edit = ServerEdit::open(&mut old_store, &mut dir, pin);
            edit.spawn(
                base_of(5, 50, vt::ZOMBIE),
                ColdBase::new(),
                unit_bounds(),
                false,
            )
            .expect("spawn in old instance");
            edit.commit().expect("commit");
        }
        assert_eq!(lives.close(old.instance), Ok(old));
        assert_eq!(lives.close(old.instance), Err(CloseRefused::NotOpen));
        assert_eq!(dir.retire_level(old.instance), 1);

        let reopened = lives.open(LevelKey::NETHER);
        assert_eq!(reopened.key, old.key);
        assert_ne!(reopened.instance, old.instance);
        let mut reopened_store = EntityStore::<ServerOccupant>::new(reopened);
        let successor_key = {
            let pin = lives.pin(reopened).expect("reopened open");
            let mut edit = ServerEdit::open(&mut reopened_store, &mut dir, pin);
            let key = edit
                .spawn(
                    base_of(5, 50, vt::ZOMBIE),
                    ColdBase::new(),
                    unit_bounds(),
                    false,
                )
                .expect("spawn in reopened instance");
            edit.commit().expect("commit");
            key
        };
        let successor_occ = ServerOccupant::Entity(successor_key);
        assert_eq!(dir.route(id(5)), Some(reopened.instance));
        assert_eq!(reopened_store.resolve_in(old.instance, id(5)), None);
        assert_eq!(
            reopened_store.resolve_in(reopened.instance, id(5)),
            Some(ServerTarget::Entity(DirectoryEntry {
                level: reopened.instance,
                occupant: successor_occ,
            }))
        );
        assert_eq!(reopened_store.directory().by_uuid(50), Some(successor_occ));

        assert_eq!(lives.pin(old).unwrap_err(), PinMiss::Retired);
        assert_eq!(lives.lifetime(old.instance), None);
        let renamed = LevelLifetime {
            key: LevelKey::OVERWORLD,
            instance: reopened.instance,
        };
        assert_eq!(
            lives.pin(renamed).unwrap_err(),
            PinMiss::KeyMismatch {
                open: LevelKey::NETHER
            }
        );
        let never = LevelLifetime {
            key: LevelKey::NETHER,
            instance: LevelInstance::new(99).expect("nonzero"),
        };
        assert_eq!(lives.pin(never).unwrap_err(), PinMiss::Unknown);
        let held = lives.pin(reopened).expect("the reopened instance is open");
        assert_eq!(
            (held.lifetime(), held.instance(), held.key()),
            (reopened, reopened.instance, LevelKey::NETHER)
        );
    }

    #[test]
    fn the_directory_inserts_both_rows_or_neither() {
        let mut dir = EntityDirectory::default();
        assert!(dir.is_empty());
        let row = DirectoryRow {
            id: id(1),
            uuid: 10,
            at: slot(0, 1),
        };
        assert_eq!(dir.insert(row), Ok(()));
        assert_eq!(
            (dir.len(), dir.by_id(id(1)), dir.by_uuid(10)),
            (1, Some(row.at), Some(row.at))
        );
        let same_id = DirectoryRow {
            id: id(1),
            uuid: 11,
            at: slot(1, 1),
        };
        assert_eq!(dir.insert(same_id), Err(DirectoryClash::Id(row.at)));
        let same_uuid = DirectoryRow {
            id: id(2),
            uuid: 10,
            at: slot(2, 1),
        };
        assert_eq!(dir.insert(same_uuid), Err(DirectoryClash::Uuid(row.at)));
        assert_eq!(dir.insert(row), Err(DirectoryClash::Id(row.at)));
        assert_eq!(
            (dir.len(), dir.by_id(id(2)), dir.by_uuid(11)),
            (1, None, None)
        );
    }

    #[test]
    fn a_rollback_never_removes_a_successors_row() {
        let mut dir = EntityDirectory::default();
        let old = DirectoryRow {
            id: id(1),
            uuid: 10,
            at: slot(0, 1),
        };
        let successor = DirectoryRow {
            id: id(1),
            uuid: 10,
            at: slot(0, 2),
        };
        dir.insert(old).unwrap();
        assert!(dir.remove_exact(old));
        assert!(dir.is_empty());
        dir.insert(successor).unwrap();
        assert!(!dir.remove_exact(old));
        assert_eq!(dir.by_id(id(1)), Some(successor.at));
        assert_eq!(dir.restore(old), Err(DirectoryClash::Id(successor.at)));
        assert!(dir.remove_exact(successor));
        assert_eq!(dir.restore(old), Ok(()));
        assert_eq!(dir.rows().collect::<Vec<_>>(), vec![(id(1), old.at)]);
    }

    #[test]
    fn every_vanilla_kind_maps_to_one_valid_family() {
        assert_eq!(KIND_COUNT, 161);
        assert_eq!((KINDS.len(), FAMILY_OF.len()), (KIND_COUNT, KIND_COUNT));
        let mut seen = HashSet::new();
        for (i, spec) in KINDS.iter().enumerate() {
            assert_eq!(u32::from(&spec.kind) as usize, i);
            assert!(seen.insert(u32::from(&spec.kind)));
            assert_eq!(spec.family, FAMILY_OF[i]);
            assert_eq!(Family::from_index(spec.family.index()), Some(spec.family));
            assert!(kind_spec(spec.kind).is_some_and(|found| std::ptr::eq(found, spec)));
        }
        for (kind, family) in [
            (vt::ENDER_DRAGON, Family::Dragon),
            (vt::ITEM, Family::Item),
            (vt::OAK_BOAT, Family::Boat),
            (vt::TNT, Family::Tnt),
            (vt::ITEM_FRAME, Family::ItemFrame),
            (vt::ARMOR_STAND, Family::ArmorStand),
            (vt::EXPERIENCE_ORB, Family::Orb),
            (vt::ZOMBIE, Family::Mob),
            (vt::MANNEQUIN, Family::Mob),
        ] {
            assert_eq!(kind_spec(kind).unwrap().family, family);
        }
    }

    #[test]
    fn unpaired_surrogates_hash_by_utf16_unit_and_stay_distinct() {
        let high = JavaString(vec![0xD800]);
        let low = JavaString(vec![0xDC00]);
        let pair = JavaString(vec![0xD83D, 0xDE00]);
        assert_eq!(high.java_hash(), 0xD800);
        assert_eq!(low.java_hash(), 0xDC00);
        assert_eq!(pair.java_hash(), 1_772_899);
        assert_ne!(high, JavaString(vec![0xFFFD]));
        assert!(high.to_string().is_err());
        let mut set = TagSet::default();
        set.extend([low.clone(), pair.clone(), high.clone()]);
        assert_eq!(set.len(), 3);
        assert!(
            set.contains(&high) && set.contains(&low) && !set.contains(&JavaString(vec![0xFFFD]))
        );
        assert_eq!(
            set.iter().cloned().collect::<Vec<_>>(),
            vec![low.clone(), high.clone(), pair.clone()]
        );
        let mut swapped = TagSet::default();
        swapped.extend([high.clone(), low.clone(), pair.clone()]);
        assert_ne!(set, swapped);
        let mut same = TagSet::default();
        same.extend([low, pair, high]);
        assert_eq!(set, same);
    }

    fn with_slot<R>(
        set: &mut TagSet,
        f: impl FnOnce(&mut LiveTagsMut<'_>) -> R,
    ) -> (R, Vec<BodyUndoTags>) {
        let mut taken = false;
        let mut saved = Vec::new();
        let mut sink = |undo: BodyUndoTags| saved.push(undo);
        let out = {
            let mut live = LiveTagsMut::new(set, Some(TagUndoSlot::new(&mut taken, &mut sink)));
            f(&mut live)
        };
        (out, saved)
    }

    fn grown_a_and_p() -> TagSet {
        let mut set = TagSet::default();
        set.extend(["a", "p"].map(js));
        let fillers: Vec<JavaString> = (0..11).map(|i| js(&format!("filler{i}"))).collect();
        set.extend(fillers.iter().cloned());
        for filler in &fillers {
            assert!(set.remove(filler));
        }
        set
    }

    #[test]
    fn a_frame_snapshots_a_tag_set_once_and_abort_restores_its_order() {
        let mut set = TagSet::default();
        set.extend(["x", "y"].map(js));
        let pre = set.clone();
        let (writes, mut saved) = with_slot(&mut set, |live| {
            (
                live.add(js("a")),
                live.add(js("b")),
                live.remove(&js("x")),
                live.add(js("a")),
                live.remove(&js("absent")),
            )
        });
        assert_eq!(writes, (true, true, true, false, false));
        assert_eq!(saved.len(), 1);
        assert_ne!(set, pre);
        let restored = saved.remove(0).0;
        assert_eq!(restored, pre);
        assert_eq!(order(&restored), order(&pre));
    }

    #[test]
    fn a_refused_tag_write_takes_no_snapshot() {
        let mut set = TagSet::default();
        set.insert(js("x"));
        let (writes, saved) =
            with_slot(&mut set, |live| (live.add(js("x")), live.remove(&js("y"))));
        assert_eq!(writes, (false, false));
        assert!(saved.is_empty());
        let mut full = TagSet::default();
        let mut live = LiveTagsMut::new(&mut full, None);
        for i in 0..MAX_ENTITY_TAGS {
            assert!(live.add(js(&format!("t{i}"))));
        }
        let (refused, saved) = with_slot(&mut full, |live| live.add(js("overflow")));
        assert!(!refused && saved.is_empty());
        assert_eq!(full.len(), MAX_ENTITY_TAGS);
    }

    #[test]
    fn reload_in_place_keeps_buckets_and_rolls_back_after_a_resize() {
        let mut set = grown_a_and_p();
        assert_eq!(order(&set), ["a", "p"]);
        let pre = set.clone();
        let bulk: Vec<JavaString> = ["p", "a"]
            .into_iter()
            .map(js)
            .chain((0..30).map(|i| js(&format!("bulk{i}"))))
            .collect();
        let (_, mut saved) = with_slot(&mut set, |live| live.reload_in_place(bulk));
        assert_eq!(saved.len(), 1);
        assert_eq!(set.len(), 32);
        assert_ne!(set, pre);
        set = saved.remove(0).0;
        assert_eq!(set, pre);
        assert_eq!(order(&set), ["a", "p"]);
        let (_, saved) = with_slot(&mut set, |live| live.reload_in_place(["p", "a"].map(js)));
        assert_eq!(order(&set), ["a", "p"]);
        assert_eq!(saved.len(), 1);
    }
}
