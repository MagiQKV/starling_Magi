pub use super::super::classes_generated::CanonicalId;
use super::types::{
    Identified, SCULK_CHARGE_PARTICLE_ID, SlotItemStack, SlotParticle, SlotParticles, SlotValue,
    java_f32_eq,
};
use super::write::SyncedSnapshotValue;
use std::mem;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU64, Ordering};
use sunrise_protocol::entity_data::{Particle, ParticleData};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SlotIdentity {
    Canonical(CanonicalId),
    Instance(NonZeroU64),
}

impl SlotIdentity {
    pub fn fresh() -> Self {
        Self::Instance(next_instance_token())
    }
}

static NEXT_INSTANCE_TOKEN: AtomicU64 = AtomicU64::new(1);

/// Process-wide, never reused, never on the wire or in saves.
pub fn next_instance_token() -> NonZeroU64 {
    let raw = NEXT_INSTANCE_TOKEN.fetch_add(1, Ordering::Relaxed);
    NonZeroU64::new(raw).expect("instance token space exhausted")
}

/// What a write stores into an identity slot, by the vanilla argument it mirrors.
#[derive(Clone, Debug)]
pub enum IdentityAssign<T> {
    ReuseCurrent,
    CanonicalDefault,
    Distinct(T),
}

impl<T: IdentitySlotValue> IdentityAssign<T> {
    /// Vanilla `copy()` / `copyWithCount()`: an empty stack copies to `EMPTY`.
    pub fn copy_of(v: &T) -> Self {
        if v.is_canonical_copy() {
            Self::CanonicalDefault
        } else {
            Self::Distinct(v.clone())
        }
    }
}

/// Read-only view of an unpacked identity slot inside class storage.
#[derive(Clone, Copy, Debug)]
pub enum IdentifiedSlotRef<'a> {
    ItemStack(&'a Identified<SlotItemStack>),
    Particle(&'a Identified<SlotParticle>),
    Particles(&'a Identified<SlotParticles>),
}

impl<'a> From<&'a Identified<SlotItemStack>> for IdentifiedSlotRef<'a> {
    fn from(slot: &'a Identified<SlotItemStack>) -> Self {
        Self::ItemStack(slot)
    }
}

impl<'a> From<&'a Identified<SlotParticle>> for IdentifiedSlotRef<'a> {
    fn from(slot: &'a Identified<SlotParticle>) -> Self {
        Self::Particle(slot)
    }
}

impl<'a> From<&'a Identified<SlotParticles>> for IdentifiedSlotRef<'a> {
    fn from(slot: &'a Identified<SlotParticles>) -> Self {
        Self::Particles(slot)
    }
}

/// Mutable view of an unpacked identity slot inside class storage.
#[derive(Debug)]
pub enum IdentifiedSlotMut<'a> {
    ItemStack(&'a mut Identified<SlotItemStack>),
    Particle(&'a mut Identified<SlotParticle>),
    Particles(&'a mut Identified<SlotParticles>),
}

impl<'a> From<&'a mut Identified<SlotItemStack>> for IdentifiedSlotMut<'a> {
    fn from(slot: &'a mut Identified<SlotItemStack>) -> Self {
        Self::ItemStack(slot)
    }
}

impl<'a> From<&'a mut Identified<SlotParticle>> for IdentifiedSlotMut<'a> {
    fn from(slot: &'a mut Identified<SlotParticle>) -> Self {
        Self::Particle(slot)
    }
}

impl<'a> From<&'a mut Identified<SlotParticles>> for IdentifiedSlotMut<'a> {
    fn from(slot: &'a mut Identified<SlotParticles>) -> Self {
        Self::Particles(slot)
    }
}

pub trait IdentitySlotValue: SlotValue {
    const CANONICAL: CanonicalId;

    fn canonical_default() -> Self;

    /// True when a Java `copy()` of this value returns the interned constant.
    fn is_canonical_copy(&self) -> bool;

    /// `Some(equals)` when the Java class overrides `equals`; `None` is reference identity.
    fn java_eq_structural(a: &Self, b: &Self) -> Option<bool>;

    fn from_slot_ref(slot: IdentifiedSlotRef<'_>) -> Option<&Identified<Self>>;

    fn from_slot_mut(slot: IdentifiedSlotMut<'_>) -> Option<&mut Identified<Self>>;

    fn into_snapshot(self, identity: SlotIdentity) -> SyncedSnapshotValue;

    fn to_snapshot(&self, identity: SlotIdentity) -> SyncedSnapshotValue;
}

/// The one Java equality rule behind `assign`, `pack_non_default` and list equality; `None` is a not-yet-allocated object.
fn java_eq_parts<T: IdentitySlotValue>(
    a: &T,
    a_identity: Option<SlotIdentity>,
    b: &T,
    b_identity: Option<SlotIdentity>,
) -> bool {
    match T::java_eq_structural(a, b) {
        Some(equal) => equal,
        None => a_identity.is_some() && a_identity == b_identity,
    }
}

pub fn java_eq_identified<T: IdentitySlotValue>(a: &Identified<T>, b: &Identified<T>) -> bool {
    java_eq_parts(&a.value, Some(a.identity), &b.value, Some(b.identity))
}

impl<T: IdentitySlotValue> PartialEq for Identified<T> {
    fn eq(&self, other: &Self) -> bool {
        java_eq_identified(self, other)
    }
}

impl<T: IdentitySlotValue> Identified<T> {
    /// `DefaultExpr::Canonical`: the slot starts as the interned constant.
    pub fn canonical() -> Self {
        let id = SlotIdentity::Canonical(T::CANONICAL);
        Self {
            value: T::canonical_default(),
            identity: id,
            initial: id,
        }
    }

    /// `DefaultExpr::Fresh`: a newly allocated object with its own token.
    pub fn fresh(value: T) -> Self {
        let id = SlotIdentity::fresh();
        Self {
            value,
            identity: id,
            initial: id,
        }
    }

    pub fn value(&self) -> &T {
        &self.value
    }

    pub fn into_value(self) -> T {
        self.value
    }

    pub fn identity(&self) -> SlotIdentity {
        self.identity
    }

    pub fn initial(&self) -> SlotIdentity {
        self.initial
    }

    /// Vanilla `isSetToDefault`: `initialValue.equals(value)`.
    pub fn is_set_to_default(&self, default_val: &T) -> bool {
        java_eq_parts(
            default_val,
            Some(self.initial),
            &self.value,
            Some(self.identity),
        )
    }

    /// Vanilla `ObjectUtils.notEqual(newValue, current)` for the object `m` would store.
    pub fn would_change(&self, m: &IdentityAssign<T>) -> bool {
        match m {
            IdentityAssign::ReuseCurrent => false,
            IdentityAssign::CanonicalDefault => !java_eq_parts(
                &T::canonical_default(),
                Some(SlotIdentity::Canonical(T::CANONICAL)),
                &self.value,
                Some(self.identity),
            ),
            IdentityAssign::Distinct(v) => {
                !java_eq_parts(v, None, &self.value, Some(self.identity))
            }
        }
    }

    /// Stores the object `m` names with no comparison; returns the replaced value and identity.
    pub(super) fn replace_with(&mut self, m: IdentityAssign<T>) -> Option<(T, SlotIdentity)> {
        let (value, identity) = match m {
            IdentityAssign::ReuseCurrent => return None,
            IdentityAssign::CanonicalDefault => (
                T::canonical_default(),
                SlotIdentity::Canonical(T::CANONICAL),
            ),
            IdentityAssign::Distinct(v) => (v, SlotIdentity::fresh()),
        };
        let old_value = mem::replace(&mut self.value, value);
        let old_identity = mem::replace(&mut self.identity, identity);
        Some((old_value, old_identity))
    }

    /// Abort path: puts back a captured value and identity; `initial` never changes.
    pub fn restore(&mut self, value: T, identity: SlotIdentity) {
        self.value = value;
        self.identity = identity;
    }

    /// In-place mutation of the held object, as `getItem().shrink(n)`; identity is untouched.
    pub(super) fn value_mut(&mut self) -> &mut T {
        &mut self.value
    }
}

impl IdentitySlotValue for SlotItemStack {
    const CANONICAL: CanonicalId = CanonicalId::EmptyStack;

    fn canonical_default() -> Self {
        Self::empty()
    }

    fn is_canonical_copy(&self) -> bool {
        self.is_empty()
    }

    fn java_eq_structural(_: &Self, _: &Self) -> Option<bool> {
        None
    }

    fn from_slot_ref(slot: IdentifiedSlotRef<'_>) -> Option<&Identified<Self>> {
        match slot {
            IdentifiedSlotRef::ItemStack(s) => Some(s),
            _ => None,
        }
    }

    fn from_slot_mut(slot: IdentifiedSlotMut<'_>) -> Option<&mut Identified<Self>> {
        match slot {
            IdentifiedSlotMut::ItemStack(s) => Some(s),
            _ => None,
        }
    }

    fn into_snapshot(self, identity: SlotIdentity) -> SyncedSnapshotValue {
        SyncedSnapshotValue::IdentifiedItem {
            value: self,
            identity,
        }
    }

    fn to_snapshot(&self, identity: SlotIdentity) -> SyncedSnapshotValue {
        SyncedSnapshotValue::IdentifiedItem {
            value: self.clone(),
            identity,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParticleEquality {
    Singleton,
    Record,
    Instance,
}

fn particle_equality(p: &Particle) -> ParticleEquality {
    match &p.data {
        None if p.id >= 0 => ParticleEquality::Singleton,
        Some(ParticleData::Trail(..) | ParticleData::Geyser(_) | ParticleData::GeyserBase(..)) => {
            ParticleEquality::Record
        }
        Some(ParticleData::Scalar(_)) if p.id == SCULK_CHARGE_PARTICLE_ID => {
            ParticleEquality::Record
        }
        _ => ParticleEquality::Instance,
    }
}

fn java_f64_eq(a: f64, b: f64) -> bool {
    a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
}

fn record_particle_eq(a: &Particle, b: &Particle) -> bool {
    a.id == b.id
        && match (&a.data, &b.data) {
            (Some(ParticleData::Trail(ta, ca, da)), Some(ParticleData::Trail(tb, cb, db))) => {
                ta.iter().zip(tb.iter()).all(|(x, y)| java_f64_eq(*x, *y)) && ca == cb && da == db
            }
            (Some(ParticleData::Geyser(x)), Some(ParticleData::Geyser(y))) => x == y,
            (Some(ParticleData::GeyserBase(x, fx)), Some(ParticleData::GeyserBase(y, fy))) => {
                x == y && java_f32_eq(*fx, *fy)
            }
            (Some(ParticleData::Scalar(x)), Some(ParticleData::Scalar(y))) => java_f32_eq(*x, *y),
            _ => false,
        }
}

impl IdentitySlotValue for SlotParticle {
    const CANONICAL: CanonicalId = CanonicalId::AreaEffectCloudDefaultParticle;

    fn canonical_default() -> Self {
        Self::default()
    }

    fn is_canonical_copy(&self) -> bool {
        false
    }

    fn java_eq_structural(a: &Self, b: &Self) -> Option<bool> {
        use ParticleEquality::{Instance, Record, Singleton};
        match (particle_equality(&a.0), particle_equality(&b.0)) {
            (Singleton, Singleton) => Some(a.0.id == b.0.id),
            (Record, Record) => Some(record_particle_eq(&a.0, &b.0)),
            (Singleton, Record) | (Record, Singleton) => Some(false),
            (Instance, _) | (_, Instance) => None,
        }
    }

    fn from_slot_ref(slot: IdentifiedSlotRef<'_>) -> Option<&Identified<Self>> {
        match slot {
            IdentifiedSlotRef::Particle(s) => Some(s),
            _ => None,
        }
    }

    fn from_slot_mut(slot: IdentifiedSlotMut<'_>) -> Option<&mut Identified<Self>> {
        match slot {
            IdentifiedSlotMut::Particle(s) => Some(s),
            _ => None,
        }
    }

    fn into_snapshot(self, identity: SlotIdentity) -> SyncedSnapshotValue {
        SyncedSnapshotValue::IdentifiedParticle {
            value: self,
            identity,
        }
    }

    fn to_snapshot(&self, identity: SlotIdentity) -> SyncedSnapshotValue {
        SyncedSnapshotValue::IdentifiedParticle {
            value: self.clone(),
            identity,
        }
    }
}

impl IdentitySlotValue for SlotParticles {
    const CANONICAL: CanonicalId = CanonicalId::EmptyParticleList;

    fn canonical_default() -> Self {
        Self::new()
    }

    fn is_canonical_copy(&self) -> bool {
        false
    }

    /// `List.equals`: same length and per-element Java equality.
    fn java_eq_structural(a: &Self, b: &Self) -> Option<bool> {
        Some(a == b)
    }

    fn from_slot_ref(slot: IdentifiedSlotRef<'_>) -> Option<&Identified<Self>> {
        match slot {
            IdentifiedSlotRef::Particles(s) => Some(s),
            _ => None,
        }
    }

    fn from_slot_mut(slot: IdentifiedSlotMut<'_>) -> Option<&mut Identified<Self>> {
        match slot {
            IdentifiedSlotMut::Particles(s) => Some(s),
            _ => None,
        }
    }

    fn into_snapshot(self, identity: SlotIdentity) -> SyncedSnapshotValue {
        SyncedSnapshotValue::IdentifiedParticles {
            value: self,
            identity,
        }
    }

    fn to_snapshot(&self, identity: SlotIdentity) -> SyncedSnapshotValue {
        SyncedSnapshotValue::IdentifiedParticles {
            value: self.clone(),
            identity,
        }
    }
}
