use crate::game::{
    boats_common::Boat,
    commands_common::Target,
    minecarts::{CartKind, Minecart},
};
use std::{
    collections::{HashMap, HashSet},
    num::NonZeroU32,
};
use sunrise_core::fast_hash::FxHashMap;
use sunrise_core::{geometry::Vec3, nbt::Tag};
use sunrise_gameplay_common::entity_uuids::EntityUuids;
use sunrise_sim::{
    join_seq::{
        JoinSeq,
        residency::{
            EntitySubtype, IdentityDetails, Journal, Kind, MembershipChange, Owner, Source,
            table::{Location, MembershipRecord, RetainedReason},
        },
    },
    mobs::{Mob, Species},
};

#[derive(Debug, Default)]
pub struct ExceptionalMembership(Option<(Option<Journal>, MembershipRecord)>);

impl ExceptionalMembership {
    #[inline(always)]
    pub fn publish(journal: Option<&Journal>, record: Option<MembershipRecord>) -> Self {
        Self(record.map(|record| {
            let journal = journal.filter(|journal| journal.membership_enabled());
            if let Some(journal) = journal {
                journal.push_membership(MembershipChange::Install(record));
            }
            (journal.cloned(), record)
        }))
    }

    #[inline(always)]
    pub fn rebind(&mut self, journal: &Journal) {
        if let Some((previous, record)) = &self.0
            && !previous
                .as_ref()
                .is_some_and(|previous| previous.same_epoch(journal))
        {
            let record = *record;
            *self = Self::default();
            *self = Self::publish(Some(journal), Some(record));
        }
    }

    #[inline(always)]
    pub(in crate::game) fn unbound_copy(&self) -> Self {
        Self::publish(None, self.record())
    }

    #[inline(always)]
    pub(in crate::game) fn record(&self) -> Option<MembershipRecord> {
        self.0.as_ref().map(|(_, record)| *record)
    }
}

impl Drop for ExceptionalMembership {
    #[inline(always)]
    fn drop(&mut self) {
        if let Some((Some(journal), record)) = &self.0 {
            journal.push_membership(MembershipChange::Remove(record.address()));
        }
    }
}

#[inline(always)]
pub fn mob_membership_subtype(mob: &Mob) -> EntitySubtype {
    if matches!(mob.species(), Species::Villager | Species::WanderingTrader) {
        EntitySubtype::Merchant
    } else {
        EntitySubtype::Ordinary
    }
}

#[inline(always)]
fn cart_membership_subtype(cart: &Minecart) -> EntitySubtype {
    match cart.kind {
        CartKind::Chest => EntitySubtype::ChestCart,
        CartKind::Furnace => EntitySubtype::FurnaceCart,
        CartKind::Hopper => EntitySubtype::HopperCart,
        CartKind::Tnt => EntitySubtype::TntCart,
        CartKind::CommandBlock => EntitySubtype::CommandCart,
        _ => EntitySubtype::Ordinary,
    }
}

#[inline(always)]
pub fn exceptional_location(
    dimension: mod_api::DimensionKey,
    kind: Kind,
    join: JoinSeq,
) -> Location {
    Location {
        owner: Owner { dimension, kind },
        join,
        source: Source::Ordinary,
    }
}

/// An entity object retained by passenger links but refused level residency.
/// Queries and tracking never visit this store; internal topology and saving do.
/// A boat or minecart is only ever a root here: mobs are the only modeled riders.
pub enum OffLevel {
    Mob(Mob),
    Boat(Boat),
    Cart(Minecart),
}

/// Formerly resident vehicles kept solely by surviving passenger edges.
pub enum RemovedVehicle {
    Mob { position: Vec3, kind: String },
    Boat(Boat),
    Cart(Minecart),
}

impl RemovedVehicle {
    #[inline(always)]
    pub fn membership_identity(&self, mob: Option<&Mob>) -> (Kind, JoinSeq, EntitySubtype) {
        match self {
            Self::Mob { .. } => (
                Kind::Mob,
                mob.map_or(JoinSeq::UNJOINED, |mob| mob.core.join),
                mob.map_or(EntitySubtype::Ordinary, mob_membership_subtype),
            ),
            Self::Boat(boat) => (Kind::Boat, boat.core.join, EntitySubtype::Ordinary),
            Self::Cart(cart) => (Kind::Cart, cart.core.join, cart_membership_subtype(cart)),
        }
    }

    pub fn position(&self) -> Vec3 {
        match self {
            Self::Mob { position, .. } => *position,
            Self::Boat(boat) => boat.core.position,
            Self::Cart(cart) => cart.core.position,
        }
    }

    pub fn retire_attachment_registration(&self) {
        match self {
            Self::Mob { .. } => {}
            Self::Boat(boat) => {
                boat.attachment_lifetime.retire();
            }
            Self::Cart(cart) => {
                cart.attachment_lifetime.retire();
            }
        }
    }

    pub fn kind(&self) -> String {
        match self {
            Self::Mob { kind, .. } => kind.clone(),
            Self::Boat(boat) => boat.entity_type(),
            Self::Cart(cart) => cart.kind.id().into(),
        }
    }
}

impl OffLevel {
    #[inline(always)]
    pub fn membership_identity(&self) -> (Kind, JoinSeq, EntitySubtype) {
        match self {
            Self::Mob(mob) => (Kind::Mob, mob.core.join, mob_membership_subtype(mob)),
            Self::Boat(boat) => (Kind::Boat, boat.core.join, EntitySubtype::Ordinary),
            Self::Cart(cart) => (Kind::Cart, cart.core.join, cart_membership_subtype(cart)),
        }
    }

    pub fn as_mob(&self) -> Option<&Mob> {
        match self {
            Self::Mob(mob) => Some(mob),
            Self::Boat(_) | Self::Cart(_) => None,
        }
    }

    pub fn as_mob_mut(&mut self) -> Option<&mut Mob> {
        match self {
            Self::Mob(mob) => Some(mob),
            Self::Boat(_) | Self::Cart(_) => None,
        }
    }

    pub fn as_boat(&self) -> Option<&Boat> {
        match self {
            Self::Boat(boat) => Some(boat),
            Self::Mob(_) | Self::Cart(_) => None,
        }
    }

    pub fn as_cart(&self) -> Option<&Minecart> {
        match self {
            Self::Cart(cart) => Some(cart),
            Self::Mob(_) | Self::Boat(_) => None,
        }
    }

    /// Only a retained mob can be removed while dependents keep it: a boat or
    /// cart is never selectable, so it leaves only with its passenger graph.
    pub fn is_removed(&self) -> bool {
        match self {
            Self::Mob(mob) => mob.removed,
            Self::Boat(_) | Self::Cart(_) => false,
        }
    }
}

/// What Sunrise remembers about loaded entities to save them faithfully.
#[derive(Default)]
pub struct EntityMemory {
    /// Runtime-only opt-outs from saving the entity as a root.
    pub transient: HashSet<u32>,
    /// UUIDs of entities by Sunrise entity ID: the one each was loaded with,
    /// or made up once something needed it (a save, a native mod's attachment).
    pub uuids: EntityUuids,
    /// The compound each mob or item entity was loaded with.
    pub raw: HashMap<u32, Tag>,
    /// Full rejected passenger objects, not resident entities or frozen NBT copies.
    /// Kept with the level while any live object graph still refers to them.
    pub off_level: HashMap<u32, OffLevel>,
    /// Formerly resident vehicles kept for vetoed dismounts, never for ticking.
    pub removed_vehicles: HashMap<u32, RemovedVehicle>,
    /// Destruction callbacks already consumed for geometry retained after removal.
    pub score_destroyed: HashSet<u32>,
    /// Mount notifications currently on the callback stack, keyed by object IDs.
    pub mount_notifications: HashSet<(u32, u32, bool)>,
    /// Deferred native removals already notified their passenger edges.
    pub notified_vehicle_removals: HashSet<u32>,
    /// Pre-removal effects in progress. The vehicle still resolves during these effects.
    pub preparing_vehicle_removals: HashSet<Target>,
    /// Vehicle destruction is logically visible before its passenger callbacks.
    pub destroying_vehicles: HashSet<Target>,
    /// Bodies that set `Entity.syncPosition` this tick, cleared after tracking.
    pub sync_body_position: HashSet<u32>,
    /// Entities that set `Entity.needsSync` (e.g. `EntityRef::push`) this tick, cleared after tracking.
    pub needs_sync_entities: HashSet<u32>,
    /// Entities that set `Entity.syncVelocity` (e.g. `EntityRef::sync_velocity`, `Entity.markHurt`)
    /// this tick, cleared after tracking.
    pub sync_velocity_entities: HashSet<u32>,
    /// Synched entity-data entries dirtied by forced writes since the last sync.
    pub forced_meta: HashMap<u32, [u64; 4]>,
    /// `Entity.noPhysics` a native mod wrote for a kind whose own struct keeps
    /// no field for it (the dragon, an area-effect cloud, an ominous item
    /// spawner, a shulker bullet): the value replaces the kind's constructor
    /// default and is never saved.
    pub no_physics: HashMap<u32, bool>,
    /// `Entity.pistonDeltas` and `pistonDeltasGameTime` for non-mob, non-player
    /// listed entities whose own struct keeps no field for it. Shared across
    /// engine piston pushes and mod `move_by(..., MoveCause::Piston)` on both sides.
    pub piston_movement: HashMap<
        u32,
        (
            sunrise_sim::join_seq::JoinSeq,
            sunrise_world::piston_movement::PistonMovement,
        ),
    >,
    /// Passengers that ride a vehicle, in load order: live entity IDs or unspawned tags.
    /// Entities of types Sunrise does not simulate, kept per chunk and
    /// written back unchanged.
    pub unknown: HashMap<(i32, i32), Vec<Tag>>,
    /// Entity sections loaded before their terrain for a save. They stay owned
    /// until unload, even when empty, so the next save can clear a departed row.
    pub hidden_entity_sections: HashSet<(i32, i32)>,
    /// The columns whose old entity record the last `prepare_entity_save` could not read.
    /// Their records stay untouched and the save as a whole is incomplete.
    pub unreadable_entity_sections: usize,
    /// The compound of orbs, arrows, falling blocks, tridents, crystals and the
    /// dragon as they were loaded, found again by type and position (one that
    /// has moved since loading is saved afresh); their UUIDs are in `uuids`.
    pub anon: HashMap<(String, [u64; 3]), (Vec3, Tag)>,
    /// UUIDs of the vehicles `restore_saved_vehicle` brought in from the
    /// player's file: their chunk copies must not spawn a second one. Cleared
    /// with the rest when a world closes.
    pub restored: HashSet<[i32; 4]>,
    /// Entities a native mod kept out of the level (`native_entity_join_level`),
    /// counted so `/summon` can fail as vanilla's refused add does.
    pub joins_canceled: u32,
    /// The latest insertion considered for `native_entity_join_level`.
    pub joined_seq: sunrise_sim::join_seq::JoinSeq,
    /// Joins admitted synchronously (`admit_fresh_join`) whose `JoinSeq` is
    /// still ahead of `joined_seq`: kept independently of `live` so a later
    /// flush never re-announces an entity that already joined and left.
    pub admitted_joins: Vec<(sunrise_sim::join_seq::JoinSeq, u32)>,
    /// The entities mods were told of and that have not left since: id (in
    /// increasing order), type, and whether the last leave sweep saw it.
    /// Only filled while a mod is loaded.
    pub live: Vec<(u32, String, bool)>,
    /// Entities a native mod removed (`entity_discard`): gone for every
    /// lookup from the call on, taken out of their lists at the next sweep of
    /// departed entities. Mobs go at once and never wait here.
    pub removals: Vec<Target>,
    pub dragon_death_canceled: Option<HashSet<[i32; 4]>>,
    pub entity_metadata_on_disk: bool,
    membership_binding: Option<(Journal, mod_api::DimensionKey)>,
    refused_membership: FxHashMap<u32, ExceptionalMembership>,
    removed_vehicle_membership: FxHashMap<u32, ExceptionalMembership>,
    // Transfer lifetimes cross the existing passenger extraction return alongside the bodies.
    pub passenger_transfers: FxHashMap<u32, ExceptionalMembership>,
}

impl EntityMemory {
    #[inline(always)]
    pub fn bind_exceptional_membership(
        &mut self,
        journal: &Journal,
        dimension: mod_api::DimensionKey,
    ) {
        if !journal.membership_enabled() {
            self.membership_binding = None;
            self.refused_membership.clear();
            for lifetime in self.removed_vehicle_membership.values_mut() {
                lifetime.rebind(journal);
            }
            return;
        }
        if self
            .membership_binding
            .as_ref()
            .is_some_and(|(old, level)| old.same_epoch(journal) && *level == dimension)
        {
            return;
        }
        self.membership_binding = Some((journal.clone(), dimension));
        self.refused_membership
            .retain(|id, _| self.off_level.contains_key(id));
        self.removed_vehicle_membership
            .retain(|id, _| self.removed_vehicles.contains_key(id));
        for (&id, object) in &self.off_level {
            let record = Self::retained_record(
                dimension,
                id,
                self.uuids.get(&id).copied(),
                object.membership_identity(),
                RetainedReason::RefusedAdmission,
            );
            self.refused_membership.remove(&id);
            self.refused_membership
                .insert(id, ExceptionalMembership::publish(Some(journal), record));
        }
        for (&id, object) in &self.removed_vehicles {
            let old = self.removed_vehicle_membership.remove(&id);
            let old_record = old.as_ref().and_then(ExceptionalMembership::record);
            drop(old);
            let (kind, join, subtype) = old_record.map_or_else(
                || object.membership_identity(None),
                |record| {
                    (
                        record.location.owner.kind,
                        record.location.join,
                        record.details.subtype,
                    )
                },
            );
            let record = Self::retained_record(
                dimension,
                id,
                self.uuids.get(&id).copied(),
                (kind, join, subtype),
                RetainedReason::RemovedVehicle,
            );
            self.removed_vehicle_membership
                .insert(id, ExceptionalMembership::publish(Some(journal), record));
        }
        for lifetime in self.passenger_transfers.values_mut() {
            lifetime.rebind(journal);
        }
    }

    #[inline(always)]
    pub fn membership_journal(&self) -> Option<&Journal> {
        self.membership_binding.as_ref().map(|(journal, _)| journal)
    }

    #[inline(always)]
    fn retained_record(
        dimension: mod_api::DimensionKey,
        id: u32,
        known_uuid: Option<[i32; 4]>,
        (kind, join, subtype): (Kind, JoinSeq, EntitySubtype),
        reason: RetainedReason,
    ) -> Option<MembershipRecord> {
        Some(MembershipRecord::retained(
            exceptional_location(dimension, kind, join),
            NonZeroU32::new(id)?,
            IdentityDetails {
                known_uuid,
                subtype,
            },
            reason,
        ))
    }

    #[inline(always)]
    pub fn insert_refused_object(
        &mut self,
        dimension: mod_api::DimensionKey,
        id: u32,
        object: OffLevel,
    ) {
        let record = Self::retained_record(
            dimension,
            id,
            self.uuids.get(&id).copied(),
            object.membership_identity(),
            RetainedReason::RefusedAdmission,
        );
        self.off_level.insert(id, object);
        self.refused_membership.remove(&id);
        if let Some((journal, _)) = &self.membership_binding {
            self.refused_membership
                .insert(id, ExceptionalMembership::publish(Some(journal), record));
        }
    }

    #[inline(always)]
    pub fn take_refused_object(&mut self, id: u32) -> Option<OffLevel> {
        let object = self.off_level.remove(&id);
        self.refused_membership.remove(&id);
        object
    }

    #[inline(always)]
    pub fn retain_off_level_payloads(&mut self, mut keep: impl FnMut(&u32, &OffLevel) -> bool) {
        let membership = &mut self.refused_membership;
        self.off_level.retain(|id, object| {
            let keep = keep(id, object);
            if !keep {
                membership.remove(id);
            }
            keep
        });
    }

    #[inline(always)]
    pub fn insert_removed_vehicle(
        &mut self,
        dimension: mod_api::DimensionKey,
        id: u32,
        vehicle: RemovedVehicle,
        identity: (Kind, JoinSeq, EntitySubtype),
    ) {
        let record = Self::retained_record(
            dimension,
            id,
            self.uuids.get(&id).copied(),
            identity,
            RetainedReason::RemovedVehicle,
        );
        self.removed_vehicles.insert(id, vehicle);
        self.removed_vehicle_membership.remove(&id);
        if record.is_some() {
            self.removed_vehicle_membership.insert(
                id,
                ExceptionalMembership::publish(
                    self.membership_binding.as_ref().map(|(journal, _)| journal),
                    record,
                ),
            );
        }
    }

    #[inline(always)]
    pub fn remove_retained_vehicle(&mut self, id: u32) {
        self.removed_vehicles.remove(&id);
        self.removed_vehicle_membership.remove(&id);
    }
}

impl EntityMemory {
    /// Move object-owned save and dirty state, not either level's residency ledger.
    /// The source still emits its leave and the destination its join.
    pub fn move_object_to(&mut self, id: u32, destination: &mut Self) {
        if let Some(uuid) = self.uuids.remove(&id) {
            destination.uuids.insert(id, uuid);
        }
        if let Some(raw) = self.raw.remove(&id) {
            destination.raw.insert(id, raw);
        }
        if self.transient.remove(&id) {
            destination.transient.insert(id);
        }
        if let Some(forced) = self.forced_meta.remove(&id) {
            destination.forced_meta.insert(id, forced);
        }
        if self.score_destroyed.remove(&id) {
            destination.score_destroyed.insert(id);
        }
    }
}

impl EntityMemory {
    pub fn force_meta(&mut self, id: u32, index: u8) {
        self.forced_meta.entry(id).or_default()[usize::from(index) / 64] |= 1 << (index % 64);
    }
}
impl EntityMemory {
    /// The UUID entity `id` was loaded or saved with: what a save writes for a
    /// field naming that entity (`entity_nbt::mob_to_nbt`'s `uuid_of`). `None`
    /// for one that has none yet, so no reference is written rather than a
    /// made-up UUID nothing would answer for.
    pub fn uuid_of(&self, id: u32) -> Option<[i32; 4]> {
        self.uuids.get(&id).copied()
    }
}

impl EntityMemory {
    /// Puts back the raw record `kept` holds, or takes out the one a spawn added where none was:
    /// the abort of a transaction whose spawn wrote over it (`journal_anon`).
    pub fn put_back_anon(&mut self, (key, was): ((String, [u64; 3]), Option<(Vec3, Tag)>)) {
        match was {
            Some(record) => self.anon.insert(key, record),
            None => self.anon.remove(&key),
        };
    }
}

impl crate::game::CommonGame<'_> {
    /// The compound an entity was loaded with (and commands have edited).
    pub fn persist_raw(&self, id: u32) -> Option<&Tag> {
        self.persist.raw.get(&id)
    }
}
impl crate::game::CommonGame<'_> {
    /// Internal object lookup, including a passenger refused level residency.
    /// This is deliberately separate from `level_entity` and native handle queries.
    pub fn mob_object(&self, id: u32) -> Option<&Mob> {
        self.entities
            .mobs
            .iter()
            .find(|mob| mob.core.id == id)
            .or_else(|| self.persist.off_level.get(&id).and_then(OffLevel::as_mob))
    }
}
