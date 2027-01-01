use super::lifecycle::{DataEntry, PairingSnapshot};
use crate::lan::player_body::PlayerEntity;
use crate::store::{
    base::SyncedBase,
    classes_generated::{
        CanonicalId, DefaultValue, KindSpec, LivingSlots, PlayerSyncedSlots, kind_spec,
    },
    cold::ColdBase,
    entity_store::{EntityStore, FamilyBody, layout_kind_spec},
    key::EntityKey,
    occupant::ServerOccupant,
    synced::{
        identity::{IdentitySlotValue, SlotIdentity},
        receive::{SyncedPackSource, WireSyncedEntry, dirty_indices},
        types::{SlotParticles, SlotValue, SyncedHeader, java_f32_eq},
        write::{read_base_slot, read_plain_slot},
    },
};
use mod_api::{__private::entity_types, EntityTypeKey};
use sunrise_protocol::{
    entity_data::Value,
    text::{literal, translatable},
};

struct EntityPackSource<'a> {
    spec: &'static KindSpec,
    base: &'a SyncedBase,
    cold: Option<&'a ColdBase>,
    body: &'a FamilyBody,
}

impl SyncedPackSource for EntityPackSource<'_> {
    fn entry(&self, index: u8) -> Option<WireSyncedEntry> {
        let slot = self.spec.layout.slots.iter().find(|s| s.index == index)?;
        let value = if index < 8 {
            read_base_slot(self.base, self.cold, index)?
        } else {
            self.body.read_slot_for_pack(index)?
        };
        Some(WireSyncedEntry {
            index,
            serializer: slot.serializer,
            value,
        })
    }

    fn is_default(&self, index: u8) -> Option<bool> {
        let pos = self
            .spec
            .layout
            .slots
            .iter()
            .position(|s| s.index == index)?;
        let default = self.spec.layout.defaults.get(pos)?;
        if let Some(ident) = self.body.is_default_identified(index) {
            return Some(ident);
        }
        let value = if index < 8 {
            read_base_slot(self.base, self.cold, index)
        } else {
            self.body.read_slot_for_pack(index)
        };
        Some(value.is_none_or(|value| value_matches_default(&value, *default)))
    }
}

struct PlayerPackSource<'a> {
    spec: &'static KindSpec,
    base: &'a SyncedBase,
    cold: &'a ColdBase,
    slots: &'a PlayerSyncedSlots,
}

impl SyncedPackSource for PlayerPackSource<'_> {
    fn entry(&self, index: u8) -> Option<WireSyncedEntry> {
        let slot = self.spec.layout.slots.iter().find(|s| s.index == index)?;
        let value = if index < 8 {
            read_base_slot(self.base, Some(self.cold), index)?
        } else {
            read_player_slot(self.slots, index)?
        };
        Some(WireSyncedEntry {
            index,
            serializer: slot.serializer,
            value,
        })
    }

    fn is_default(&self, index: u8) -> Option<bool> {
        let pos = self
            .spec
            .layout
            .slots
            .iter()
            .position(|s| s.index == index)?;
        let default = self.spec.layout.defaults.get(pos)?;
        if index == 10 {
            return Some(
                self.slots
                    .living
                    .data_effect_particles
                    .is_set_to_default(&SlotParticles::canonical_default()),
            );
        }
        let value = if index < 8 {
            read_base_slot(self.base, Some(self.cold), index)
        } else {
            read_player_slot(self.slots, index)
        };
        Some(value.is_none_or(|value| value_matches_default(&value, *default)))
    }
}

fn read_living(living: &LivingSlots, index: u8) -> Option<Value> {
    match index {
        8 => Some(read_plain_slot(&living.data_living_entity_flags)),
        9 => Some(read_plain_slot(&living.data_health_id)),
        10 => Some(living.data_effect_particles.value().to_wire()),
        11 => Some(read_plain_slot(&living.data_effect_ambience_id)),
        12 => Some(read_plain_slot(&living.data_arrow_count_id)),
        13 => Some(read_plain_slot(&living.data_stinger_count_id)),
        14 => Some(read_plain_slot(&living.sleeping_pos_id)),
        _ => None,
    }
}

fn read_player_slot(slots: &PlayerSyncedSlots, index: u8) -> Option<Value> {
    match index {
        8..=14 => read_living(&slots.living, index),
        15 => Some(read_plain_slot(&slots.avatar.data_player_main_hand)),
        16 => Some(read_plain_slot(
            &slots.avatar.data_player_mode_customisation,
        )),
        17 => Some(read_plain_slot(&slots.player.data_player_absorption_id)),
        18 => Some(read_plain_slot(&slots.player.data_score_id)),
        19 => Some(read_plain_slot(&slots.player.data_shoulder_parrot_left)),
        20 => Some(read_plain_slot(&slots.player.data_shoulder_parrot_right)),
        _ => None,
    }
}

fn value_matches_default(value: &Value, default: DefaultValue) -> bool {
    match default {
        DefaultValue::Byte(d) => matches!(value, Value::Byte(v) if *v == d),
        DefaultValue::Int(d) => matches!(value, Value::Int(v) if *v == d),
        DefaultValue::Long(d) => matches!(value, Value::Long(v) if *v == d),
        DefaultValue::Float(d) => matches!(value, Value::Float(v) if java_f32_eq(*v, d)),
        DefaultValue::Bool(d) => matches!(value, Value::Bool(v) if *v == d),
        DefaultValue::Str(d) => matches!(value, Value::String(v) if v == d),
        DefaultValue::EmptyComponent => matches!(value, Value::Text(v) if *v == literal("")),
        DefaultValue::OptEmpty => matches!(
            value,
            Value::OptText(None) | Value::OptPos(None) | Value::OptUuid(None) | Value::Id(0)
        ),
        DefaultValue::OptTranslatableComponent(key) => {
            matches!(value, Value::OptText(Some(v)) if *v == translatable(key, &[]))
        }
        DefaultValue::Pose(d)
        | DefaultValue::HumanoidArm(d)
        | DefaultValue::Direction(d)
        | DefaultValue::DyeColor(d)
        | DefaultValue::EnumId(d) => matches!(value, Value::Id(v) if *v == i32::from(d)),
        DefaultValue::BlockPos(d) => matches!(value, Value::Pos(v) if *v == d),
        DefaultValue::Rotations(d) | DefaultValue::Vec3f(d) => matches!(
            value,
            Value::Floats(v) if v.len() == 3 && v.iter().zip(d.iter()).all(|(a, b)| java_f32_eq(*a, *b))
        ),
        DefaultValue::Quatf(d) => matches!(
            value,
            Value::Floats(v) if v.len() == 4 && v.iter().zip(d.iter()).all(|(a, b)| java_f32_eq(*a, *b))
        ),
        DefaultValue::BlockState(name) => name == "minecraft:air" && matches!(value, Value::Id(0)),
        DefaultValue::Canonical(CanonicalId::EmptyStack) => matches!(value, Value::Item(None)),
        DefaultValue::Canonical(CanonicalId::EmptyParticleList) => {
            matches!(value, Value::Particles(list) if list.is_empty())
        }
        // Needs registry or constructor context; always packed (the identified path decides canonical particles).
        DefaultValue::Canonical(CanonicalId::AreaEffectCloudDefaultParticle)
        | DefaultValue::DefaultProfile
        | DefaultValue::VillagerDefault
        | DefaultValue::ZombieVillagerRandom
        | DefaultValue::FreshItem(_)
        | DefaultValue::RegistryDefault(_)
        | DefaultValue::RegistryAny(_) => false,
    }
}

fn data_entry(source: &impl SyncedPackSource, index: u8) -> DataEntry {
    let WireSyncedEntry {
        index,
        serializer,
        value,
    } = source
        .entry(index)
        .unwrap_or_else(|| panic!("synced slot {index} has no entry to pack"));
    DataEntry {
        index,
        serializer,
        value,
    }
}

fn push_dirty(
    base_dirty: u8,
    header: SyncedHeader,
    source: &impl SyncedPackSource,
    out: &mut Vec<DataEntry>,
) {
    out.extend(dirty_indices(base_dirty, header).map(|index| data_entry(source, index)));
}

fn push_non_default(
    indices: impl IntoIterator<Item = u8>,
    source: &impl SyncedPackSource,
    out: &mut Vec<DataEntry>,
) {
    for index in indices {
        let default = source
            .is_default(index)
            .unwrap_or_else(|| panic!("synced slot {index} has no default to compare"));
        if !default {
            out.push(data_entry(source, index));
        }
    }
}

pub fn entity_has_dirty_data(store: &EntityStore<ServerOccupant>, key: EntityKey) -> bool {
    let Some(base) = store.base(key) else {
        return false;
    };
    let header = store
        .body(key)
        .map_or(SyncedHeader::default(), |body| *body.header());
    base.synced().dirty != 0 || header.any_dirty()
}

pub fn player_has_dirty_data(
    store: &EntityStore<ServerOccupant>,
    body: crate::lan::player_record::PlayerBody,
) -> bool {
    let Some(player) = store.player_body(body) else {
        return false;
    };
    player.synced_base().dirty != 0 || player.synced_slots().header.any_dirty()
}

pub fn pack_entity_dirty(
    store: &EntityStore<ServerOccupant>,
    key: EntityKey,
    out: &mut Vec<DataEntry>,
) {
    let (Some(base), Some(body)) = (store.base(key), store.body(key)) else {
        return;
    };
    pack_entity_dirty_parts(base.kind, base.synced(), store.cold(key), body, out);
}

/// `SynchedEntityData.packDirty` over one entity's parts, in slot order; the caller clears exactly the latches it packed.
pub(crate) fn pack_entity_dirty_parts(
    kind: EntityTypeKey,
    base: &SyncedBase,
    cold: Option<&ColdBase>,
    body: &FamilyBody,
    out: &mut Vec<DataEntry>,
) {
    if base.dirty == 0 && !body.header().any_dirty() {
        return;
    }
    let spec = layout_kind_spec(kind, Some(body));
    let source = EntityPackSource {
        spec,
        base,
        cold,
        body,
    };
    push_dirty(base.dirty, *body.header(), &source, out);
}

pub(crate) fn pack_entity_non_default_parts(
    kind: EntityTypeKey,
    base: &SyncedBase,
    cold: Option<&ColdBase>,
    body: &FamilyBody,
    out: &mut Vec<DataEntry>,
) {
    let spec = layout_kind_spec(kind, Some(body));
    let source = EntityPackSource {
        spec,
        base,
        cold,
        body,
    };
    push_non_default(spec.layout.slots.iter().map(|s| s.index), &source, out);
}

pub fn pack_entity_non_default(
    store: &EntityStore<ServerOccupant>,
    key: EntityKey,
    out: &mut Vec<DataEntry>,
) {
    let (Some(base), Some(body)) = (store.base(key), store.body(key)) else {
        return;
    };
    pack_entity_non_default_parts(base.kind, base.synced(), store.cold(key), body, out);
}

pub fn entity_pairing_snapshot(
    store: &EntityStore<ServerOccupant>,
    key: EntityKey,
) -> PairingSnapshot {
    let mut entries = Vec::new();
    pack_entity_non_default(store, key, &mut entries);
    PairingSnapshot::new(entries)
}

pub(crate) fn pack_player_parts_dirty(
    base: &SyncedBase,
    cold: &ColdBase,
    slots: &PlayerSyncedSlots,
    out: &mut Vec<DataEntry>,
) {
    if base.dirty == 0 && !slots.header.any_dirty() {
        return;
    }
    let Some(spec) = kind_spec(entity_types::PLAYER) else {
        return;
    };
    let source = PlayerPackSource {
        spec,
        base,
        cold,
        slots,
    };
    push_dirty(base.dirty, slots.header, &source, out);
}

pub(crate) fn pack_player_parts_non_default(
    base: &SyncedBase,
    cold: &ColdBase,
    slots: &PlayerSyncedSlots,
    out: &mut Vec<DataEntry>,
) {
    let Some(spec) = kind_spec(entity_types::PLAYER) else {
        return;
    };
    let source = PlayerPackSource {
        spec,
        base,
        cold,
        slots,
    };
    push_non_default(spec.layout.slots.iter().map(|s| s.index), &source, out);
}

pub fn pack_player_dirty(
    store: &EntityStore<ServerOccupant>,
    body: crate::lan::player_record::PlayerBody,
    out: &mut Vec<DataEntry>,
) {
    let Some(player) = store.player_body(body) else {
        return;
    };
    pack_player_parts_dirty(
        player.synced_base(),
        player.cold(),
        player.synced_slots(),
        out,
    );
}

pub fn pack_player_non_default(
    store: &EntityStore<ServerOccupant>,
    body: crate::lan::player_record::PlayerBody,
    out: &mut Vec<DataEntry>,
) {
    let Some(player) = store.player_body(body) else {
        return;
    };
    pack_player_parts_non_default(
        player.synced_base(),
        player.cold(),
        player.synced_slots(),
        out,
    );
}

pub fn player_pairing_snapshot(
    store: &EntityStore<ServerOccupant>,
    body: crate::lan::player_record::PlayerBody,
) -> PairingSnapshot {
    let mut entries = Vec::new();
    pack_player_non_default(store, body, &mut entries);
    PairingSnapshot::new(entries)
}

pub fn player_entity_has_dirty_data(entity: &PlayerEntity) -> bool {
    entity.synced_base().dirty != 0 || entity.synced_slots().header.any_dirty()
}

pub fn pack_player_entity_dirty(entity: &PlayerEntity, out: &mut Vec<DataEntry>) {
    pack_player_parts_dirty(
        entity.synced_base(),
        entity.cold(),
        entity.synced_slots(),
        out,
    );
}

pub fn pack_player_entity_non_default(entity: &PlayerEntity, out: &mut Vec<DataEntry>) {
    pack_player_parts_non_default(
        entity.synced_base(),
        entity.cold(),
        entity.synced_slots(),
        out,
    );
}

pub fn player_entity_pairing_snapshot(entity: &PlayerEntity) -> PairingSnapshot {
    let mut entries = Vec::new();
    pack_player_entity_non_default(entity, &mut entries);
    PairingSnapshot::new(entries)
}

pub fn is_canonical_identity(identity: SlotIdentity) -> bool {
    matches!(identity, SlotIdentity::Canonical(_))
}
