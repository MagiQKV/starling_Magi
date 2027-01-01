use super::{
    actors::ActorRef, entity_server::ServerEntity, persist::ChunkKey, ride_transitions::RideCause,
};
use crate::game::server_side::lan_entities::commit_next_entity_id;
use std::collections::HashSet;
use sunrise_core::{geometry::Vec3, nbt::Tag};
use sunrise_gameplay_common::game::general::{
    GeneralEntityRecord, GeneralRecordCheck, GeneralRow, GeneralTypeCatalog, GeneralTypeEnvelope,
    check_general_record, check_record_fields, format, general_key, general_type_catalog, limits,
    nbt_size, quarantined_kind, read_general_record,
};
use sunrise_sim::store::{
    base::{BaseFlags, DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
    occupant::ServerOccupant,
};

impl crate::game::ServerGame<'_> {
    /// A general row's own record. Passengers are written by the shared tree walker.
    pub fn general_row_record(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
        transferring: bool,
    ) -> Option<GeneralEntityRecord> {
        let key = general_key(&lp.common.lv, id)?;
        let (row, base) = (
            lp.common.lv.bodies.general.get(key)?,
            lp.common.lv.store.base(key)?,
        );
        if !transferring
            && general_type_catalog().save_policy(row.type_slot)
                == mod_api::GeneralSavePolicy::NoSave
        {
            return None;
        }
        let (position, velocity) = (base.position(), base.velocity);
        Some(GeneralEntityRecord {
            position: [position.x, position.y, position.z],
            velocity: [velocity.x, velocity.y, velocity.z],
            rotation: row.rotation,
            uuid: row.uuid,
            owner: row.owner,
            custom_name: row.custom_name.clone(),
            custom_name_visible: row.custom_name_visible,
            base: row.base,
            on_ground: row.on_ground,
            fall_distance: row.fall_distance,
            envelope: GeneralTypeEnvelope {
                type_key: general_type_catalog().key(row.type_slot).to_owned(),
                payload_version: row.payload_version,
                payload_bytes: row.payload_bytes.clone(),
            },
            passengers: Vec::new(),
        })
    }

    /// A general row and its passengers. A dimension transfer includes live
    /// objects even when their `EntityType` does not serialize to disk.
    pub fn general_tree_nbt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        transferring: bool,
    ) -> Option<Tag> {
        let mut tag = self.general_own_nbt(lp, id, transferring)?;
        self.put_passengers(lp, &mut tag, id);
        Some(tag)
    }

    /// A general row's own compound with its attachments, before its passengers.
    pub(in crate::game::server_side) fn general_own_nbt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        transferring: bool,
    ) -> Option<Tag> {
        let mut tag = self.general_row_record(lp, id, transferring)?.to_tag();
        self.write_entity_attachments(lp, &mut tag, id);
        Some(tag)
    }

    /// The unknown-kind gate of the load pass (`spawn_loaded_entity`): may
    /// this record of a kind no listed family claims go to `load_other`,
    /// the existing preserve-byte-for-byte path? An unknown `minecraft:`
    /// kind and a bare vanilla name keep that existing path unchanged. A
    /// namespaced kind of a loaded mod that never declared the type is
    /// skipped with a warning (its own mod would own the record, and a
    /// table that is not its own must not keep it). A kind of a namespace
    /// no loaded mod owns — a missing mod's record — is preserved, within
    /// the quarantine bounds: a record over
    /// [`limits::QUARANTINE_RECORD_LIMIT`], or a chunk already holding
    /// [`limits::QUARANTINE_CHUNK_LIMIT`] of them, is skipped with a
    /// warning instead. What passes is preserved exactly as loaded: the
    /// unknown-kind path holds the compound untouched (`persist.raw`),
    /// never ticks it (an `OtherEntity` has no tick) and writes it back
    /// from that store.
    pub fn general_quarantine_admits(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        tag: &Tag,
        kind: &str,
        at: Vec3,
    ) -> bool {
        let Some((namespace, _)) = kind.split_once(':') else {
            return true;
        };
        if namespace == "minecraft" {
            return true;
        }
        // A declared root can have been handed back because a rider's mod
        // is absent. Apply namespace ownership to the unresolved tree types,
        // not to the already-resolved root.
        fn missing_types_owned(record: &GeneralEntityRecord) -> bool {
            let key = &record.envelope.type_key;
            (general_type_catalog().slot(key).is_some()
                || key
                    .split_once(':')
                    .is_some_and(|(ns, _)| ns != "minecraft" && !mod_namespace_loaded(ns)))
                && record.passengers.iter().all(missing_types_owned)
        }
        let missing_tree = general_type_catalog().slot(kind).is_some()
            && read_general_record(tag, &|rider| self.loads_as_mob_passenger(rider))
                .is_ok_and(|record| missing_types_owned(&record));
        if mod_namespace_loaded(namespace) && !missing_tree {
            log::warn!(
                "Sunrise: {kind} names no type of loaded mod {namespace}; skipping its record"
            );
            return false;
        }
        let size = nbt_size(tag);
        if size > limits::QUARANTINE_RECORD_LIMIT {
            log::warn!(
                "Sunrise: quarantined general entity record of {size} bytes exceeds {}; skipping it",
                limits::QUARANTINE_RECORD_LIMIT
            );
            return false;
        }
        let chunk = chunk_of(at);
        let quarantined_here = lp.common.lv.persist.unknown.get(&chunk).map_or(0, |kept| {
            kept.iter()
                .filter(|record| {
                    sunrise_sim::entity_nbt::kind(record)
                        .is_some_and(|kind| quarantined_kind(&kind))
                })
                .count()
        });
        if quarantined_here >= limits::QUARANTINE_CHUNK_LIMIT {
            log::warn!(
                "Sunrise: chunk {:?} already holds {} quarantined general entity records; skipping the next",
                chunk,
                limits::QUARANTINE_CHUNK_LIMIT
            );
            return false;
        }
        true
    }

    /// The outer transfer boundary for a fixture turn: stages and publishes the cross-level moves it raised.
    #[cfg(any(test, feature = "test-support"))]
    pub fn drain_raised_transfers(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        self.drain_transfers(lp);
    }

    /// `EntityType.loadEntityRecursive`: an entity that cannot be created never
    /// brings its passengers into the candidate tree. Prune before UUID checks
    /// or decoding general payloads, including under vanilla vehicle records.
    pub(in crate::game) fn retain_feature_eligible_entity_tree(&self, tag: &mut Tag) -> bool {
        let catalog = general_type_catalog();
        if catalog.is_empty() {
            return true;
        }
        let features = mod_api::FeatureFlags::new(self.level.enabled_features.as_arc().clone());
        fn retain(
            game: &crate::game::ServerGame<'_>,
            tag: &mut Tag,
            catalog: &GeneralTypeCatalog,
            features: &mod_api::FeatureFlags,
        ) -> bool {
            let Some(kind) = sunrise_sim::entity_nbt::kind(tag) else {
                return true;
            };
            let slot = catalog.slot(&kind);
            // An unavailable mod's raw record is opaque and stays intact for quarantine.
            if slot.is_none()
                && quarantined_kind(&kind)
                && !game.res.mob_types().contains_key(&kind)
            {
                return true;
            }
            if let Some(slot) = slot
                && !catalog.is_enabled(slot, features)
            {
                let missing: Vec<_> = catalog
                    .required_features(slot)
                    .iter()
                    .filter(|&&flag| !features.contains_flag(flag))
                    .map(|flag| flag.id())
                    .collect();
                log::warn!(
                    "Skipping entity with id {kind}: missing feature flags {}",
                    missing.join(", ")
                );
                return false;
            }
            if let Tag::Compound(compound) = tag
                && let Some(Tag::List(riders)) = compound.get_mut(&format::PASSENGERS.into())
            {
                riders.retain_mut(|rider| retain(game, rider, catalog, features));
            }
            true
        }
        retain(self, tag, catalog, &features)
    }

    /// Load one saved general entity tree whose root kind the frozen
    /// registry holds: tag → record → every check, then the whole tree
    /// publishes through the same join boundary a fresh spawn takes. A
    /// structurally sound tree of types this load cannot resolve hands the
    /// tag back (`Err`), so the missing mod's record keeps byte for byte by
    /// the existing unknown-kind path; every other refusal — a malformed
    /// envelope, a structural fault, a UUID a live level entity already
    /// owns — drops the whole tree with a warning and publishes nothing.
    pub(in crate::game::server_side) fn load_general_tree(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: Tag,
    ) -> Result<(), Tag> {
        match self.load_general_passenger(lp, &tag, None) {
            Ok(_) => Ok(()),
            Err(()) => Err(tag),
        }
    }

    pub(in crate::game::server_side) fn load_general_passenger(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: &Tag,
        mount: Option<u32>,
    ) -> Result<Option<u32>, ()> {
        let record = match read_general_record(tag, &|rider| self.loads_as_mob_passenger(rider)) {
            Ok(record) => record,
            Err(error) => {
                log::warn!(
                    "Sunrise: refusing general entity record: {}",
                    error.message()
                );
                return Ok(None);
            }
        };
        self.admit_general_record_with_mount(lp, record, tag, mount)
    }

    /// Admit one general record tree: every check, then its rows spawned into the store; the join flush is the caller's.
    pub(in crate::game::server_side) fn admit_general_record(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        record: GeneralEntityRecord,
        tag: &Tag,
    ) -> Result<Option<u32>, ()> {
        self.admit_general_record_with_mount(lp, record, tag, None)
    }

    fn admit_general_record_with_mount(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        record: GeneralEntityRecord,
        tag: &Tag,
        mount: Option<u32>,
    ) -> Result<Option<u32>, ()> {
        let catalog = general_type_catalog();
        match check_general_record(&record, |key| catalog.slot(key).is_some()) {
            Ok(GeneralRecordCheck::Ready) => {}
            Ok(GeneralRecordCheck::UnknownType) => return Err(()),
            Err(error) => {
                log::warn!(
                    "Sunrise: refusing general entity record: {}",
                    error.message()
                );
                return Ok(None);
            }
        }
        // A UUID a live entity of the level already owns refuses the whole
        // tree (`uuid_admission_refused`, the boundary every loaded kind
        // shares), before any row of it exists.
        if general_tree_uuid_admission_refused(lp, self, &record) {
            log::warn!(
                "Sunrise: refusing general entity record: a live entity owns its uuid {:?}",
                record.uuid
            );
            return Ok(None);
        }
        Ok(Some(self.insert_general_record(lp, record, tag, mount)))
    }

    /// Read one spawner passenger without its riders. The spawner loads
    /// those separately and resolves UUID residency in preorder, not with
    /// the saved general tree's structural checks.
    pub(in crate::game::server_side) fn decode_general_spawn_passenger(
        tag: &Tag,
        kind: &str,
    ) -> Option<(usize, GeneralEntityRecord)> {
        let slot = general_type_catalog().slot(kind)?;
        let record = read_general_record(tag, &|_| false)
            .and_then(|record| {
                check_record_fields(&record)?;
                Ok(record)
            })
            .map_err(|error| {
                log::warn!(
                    "Sunrise: refusing general entity record: {}",
                    error.message()
                );
            })
            .ok()?;
        Some((slot, record))
    }

    /// Insert one saved general record and its riders in seat order.
    fn insert_general_record(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut record: GeneralEntityRecord,
        tag: &Tag,
        mount: Option<u32>,
    ) -> u32 {
        let slot = general_type_catalog()
            .slot(&record.envelope.type_key)
            .expect("check_general_record resolved every type of the tree");
        let riders = std::mem::take(&mut record.passengers);
        let id = self.insert_general_row(lp, slot, record, tag, mount);
        if let Some(Tag::List(list)) = tag.get(format::PASSENGERS) {
            let mut general = riders.into_iter();
            for rider in list {
                if self.loads_as_mob_passenger(rider) {
                    self.load_mob(lp, rider.clone(), Some(id));
                } else if let Some(record) = general.next() {
                    self.insert_general_record(lp, record, rider, Some(id));
                }
            }
        }
        id
    }

    /// Spawn one validated record into the store and seat it on `mount`; the caller owns its passenger traversal.
    pub(in crate::game::server_side) fn insert_general_row(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        slot: usize,
        record: GeneralEntityRecord,
        tag: &Tag,
        mount: Option<u32>,
    ) -> u32 {
        let id = commit_next_entity_id(&mut self.server.next_entity);
        self.remember_uuid(lp, id, Some(record.uuid), tag);
        let position = Vec3::new(record.position[0], record.position[1], record.position[2]);
        let entity_id = mod_api::EntityId::new(id).expect("entity ids start at 1");
        let mut base = EntityBase::new(
            entity_id,
            general_type_catalog().type_key(slot),
            record.uuid,
            position,
            DEFAULT_MAX_AIR,
        );
        let [x, y, z] = record.velocity;
        base.velocity = Vec3::new(x, y, z);
        [base.yaw, base.pitch] = record.rotation;
        base.fall_distance = record.fall_distance;
        base.flags.set(BaseFlags::ON_GROUND, record.on_ground);
        let mut row = GeneralRow {
            uuid: record.uuid,
            type_slot: slot,
            previous: position,
            rotation: record.rotation,
            previous_rotation: record.rotation,
            owner: record.owner,
            fall_distance: record.fall_distance,
            custom_name: record.custom_name,
            custom_name_visible: record.custom_name_visible,
            base: record.base,
            on_ground: record.on_ground,
            tick_count: 0,
            no_physics: false,
            horizontal_collision: false,
            vertical_collision: false,
            vertical_collision_below: false,
            fluids: Default::default(),
            under_water: false,
            payload_version: record.envelope.payload_version,
            payload_bytes: record.envelope.payload_bytes,
            boarding_cooldown: 0,
            attachment_lifetime: Default::default(),
        };
        self.bind_saved_entity_attachments(lp, id, &mut row.attachment_lifetime);
        let bounds = row.bounds_at(position);
        let mut edit = self.edit_server_tx(lp);
        let key = edit
            .spawn(base, ColdBase::new(), bounds, true)
            .expect("the admission refused every live uuid");
        row.write_base_slots(&mut edit, key);
        edit.commit().expect("a root spawn scope commits");
        lp.common.lv.bodies.general.insert(key, row);
        if let Some(vehicle) = mount.and_then(mod_api::EntityId::new) {
            let _ = self.start_riding_actor(
                lp,
                ActorRef::Entity(entity_id),
                ActorRef::Entity(vehicle),
                true,
                RideCause::Load,
            );
        }
        id
    }
}

/// Whether a namespace belongs to a loaded package: its own id or one of
/// its manifest's namespaces (`owns_namespace`, read from the engine side).
fn mod_namespace_loaded(namespace: &str) -> bool {
    mod_api::__private::loaded_mods().iter().any(|package| {
        package.id() == namespace || package.namespaces().any(|owned| owned == namespace)
    })
}

/// Whether any UUID of the record tree names a live entity of the level
/// (`uuid_admission_refused` over the whole tree, in preorder).
fn general_tree_uuid_admission_refused(
    lp: &crate::game::server_side::ServerTurn,
    game: &crate::game::ServerGame<'_>,
    record: &GeneralEntityRecord,
) -> bool {
    fn refused(
        lp: &crate::game::server_side::ServerTurn,
        game: &crate::game::ServerGame<'_>,
        record: &GeneralEntityRecord,
    ) -> bool {
        game.uuid_admission_refused(lp, Some(record.uuid))
            || record
                .passengers
                .iter()
                .any(|rider| refused(lp, game, rider))
    }
    refused(lp, game, record)
}

impl ServerEntity for GeneralRow {
    const SERIALIZES_ATTACHMENTS: bool = true;

    #[inline(always)]
    fn type_key(&self) -> mod_api::EntityTypeKey {
        general_type_catalog().type_key(self.type_slot)
    }

    fn save_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        key: EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let row = lp.common.lv.bodies.general.get(key)?;
        // `noSave`: instances produce zero persisted records.
        if general_type_catalog().save_policy(row.type_slot) == mod_api::GeneralSavePolicy::NoSave {
            return None;
        }
        // A rider saves inside its root's record, never as its own.
        if lp
            .common
            .lv
            .store
            .riding()
            .is_passenger(ServerOccupant::Entity(key))
        {
            return None;
        }
        let base = lp.common.lv.store.base(key)?;
        let (chunk, id) = (chunk_of(base.position()), base.id.get());
        if !keys.contains(&chunk) {
            return None;
        }
        Some((chunk, game.general_tree_nbt(lp, id, false)?))
    }
    fn load_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        kind: &str,
        _uuid: Option<[i32; 4]>,
        _player_uuid: Option<[i32; 4]>,
        tag: Tag,
    ) -> Result<(), Tag> {
        // Only a type the frozen registry holds loads here; anything else
        // hands the compound back for the unknown-kind paths.
        if general_type_catalog().slot(kind).is_none() {
            return Err(tag);
        }
        game.load_general_tree(lp, tag)
    }
}

/// The chunk a position lies in, the save walk's own arithmetic.
fn chunk_of(at: Vec3) -> ChunkKey {
    ((at.x.floor() as i32) >> 4, (at.z.floor() as i32) >> 4)
}

#[path = "general/hurt.rs"]
mod hurt;

#[cfg(test)]
#[path = "general/hurt_tests.rs"]
mod hurt_tests;

#[path = "general/tick.rs"]
mod tick;
