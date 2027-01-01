use super::super::base::{
    BASE_SLOT_AIR_SUPPLY, BASE_SLOT_CUSTOM_NAME, BASE_SLOT_CUSTOM_NAME_VISIBLE,
    BASE_SLOT_NO_GRAVITY, BASE_SLOT_POSE, BASE_SLOT_SHARED_FLAGS, BASE_SLOT_SILENT,
    BASE_SLOT_TICKS_FROZEN, EntityPose, SYNCED_BIT_CUSTOM_NAME_VISIBLE, SYNCED_BIT_NO_GRAVITY,
    SYNCED_BIT_SILENT, SyncedBase,
};
use super::super::classes_generated::ClassId;
use super::super::cold::ColdBase;
use super::super::key::Occupant;
use super::identity::{
    IdentifiedSlotMut, IdentifiedSlotRef, IdentityAssign, IdentitySlotValue, SlotIdentity,
};
use super::receive::SyncedWireValue;
use super::types::{
    Accessor, Ancestor, Changed, Class, ForcedAccessor, Identified, IdentityAccessor,
    SlotItemStack, SlotParticle, SlotParticles, SlotValue,
};
use core::marker::PhantomData;
use std::{mem, sync::Arc};
use sunrise_protocol::entity_data::Value;

/// Canonical synced-slot before-image stored directly in `Inverse::Synced`.
#[derive(Clone, Debug, PartialEq)]
pub enum SyncedSnapshotValue {
    Plain(SyncedWireValue),
    IdentifiedItem {
        value: SlotItemStack,
        identity: SlotIdentity,
    },
    IdentifiedParticle {
        value: SlotParticle,
        identity: SlotIdentity,
    },
    IdentifiedParticles {
        value: SlotParticles,
        identity: SlotIdentity,
    },
}

impl SyncedSnapshotValue {
    pub fn of_plain<T: SlotValue>(value: T) -> Self {
        Self::Plain(value.into_wire())
    }

    pub fn of_identified<T: IdentitySlotValue>(value: T, identity: SlotIdentity) -> Self {
        value.into_snapshot(identity)
    }

    pub const fn identity(&self) -> Option<SlotIdentity> {
        match self {
            Self::Plain(_) => None,
            Self::IdentifiedItem { identity, .. }
            | Self::IdentifiedParticle { identity, .. }
            | Self::IdentifiedParticles { identity, .. } => Some(*identity),
        }
    }

    pub const fn as_plain(&self) -> Option<&SyncedWireValue> {
        match self {
            Self::Plain(value) => Some(value),
            Self::IdentifiedItem { .. }
            | Self::IdentifiedParticle { .. }
            | Self::IdentifiedParticles { .. } => None,
        }
    }

    pub fn to_wire(&self) -> SyncedWireValue {
        match self {
            Self::Plain(value) => value.clone(),
            Self::IdentifiedItem { value, .. } => value.to_wire(),
            Self::IdentifiedParticle { value, .. } => value.to_wire(),
            Self::IdentifiedParticles { value, .. } => value.to_wire(),
        }
    }
}

/// Projects one packed base or cold slot (`0..8`) into its canonical wire value.
pub fn read_base_slot(
    base: &SyncedBase,
    cold: Option<&ColdBase>,
    index: u8,
) -> Option<SyncedWireValue> {
    match index {
        BASE_SLOT_SHARED_FLAGS => Some(Value::Byte(base.shared_flags as i8)),
        BASE_SLOT_AIR_SUPPLY => Some(Value::Int(base.air)),
        BASE_SLOT_CUSTOM_NAME => Some(Value::OptText(cold.and_then(|c| c.custom_name().cloned()))),
        BASE_SLOT_CUSTOM_NAME_VISIBLE => Some(Value::Bool(base.custom_name_visible())),
        BASE_SLOT_SILENT => Some(Value::Bool(base.silent())),
        BASE_SLOT_NO_GRAVITY => Some(Value::Bool(base.no_gravity())),
        BASE_SLOT_POSE => Some(Value::Id(base.pose.id())),
        BASE_SLOT_TICKS_FROZEN => Some(Value::Int(base.ticks_frozen)),
        _ => None,
    }
}

/// Writes one packed base or cold slot (`0..8`), returning the previous value by move/copy.
pub fn write_base_slot(
    base: &mut SyncedBase,
    cold: Option<&mut ColdBase>,
    index: u8,
    value: SyncedWireValue,
) -> Option<SyncedWireValue> {
    match (index, value) {
        (BASE_SLOT_SHARED_FLAGS, Value::Byte(next)) => {
            let prev = mem::replace(&mut base.shared_flags, next as u8);
            Some(Value::Byte(prev as i8))
        }
        (BASE_SLOT_AIR_SUPPLY, Value::Int(next)) => {
            Some(Value::Int(mem::replace(&mut base.air, next)))
        }
        (BASE_SLOT_CUSTOM_NAME, Value::OptText(next)) => {
            let cold = cold?;
            let prev = cold.set_custom_name_raw(next.map(Arc::new));
            Some(Value::OptText(prev.map(Arc::unwrap_or_clone)))
        }
        (BASE_SLOT_CUSTOM_NAME_VISIBLE, Value::Bool(next)) => {
            let prev = base.custom_name_visible();
            base.set_bit_raw(SYNCED_BIT_CUSTOM_NAME_VISIBLE, next);
            Some(Value::Bool(prev))
        }
        (BASE_SLOT_SILENT, Value::Bool(next)) => {
            let prev = base.silent();
            base.set_bit_raw(SYNCED_BIT_SILENT, next);
            Some(Value::Bool(prev))
        }
        (BASE_SLOT_NO_GRAVITY, Value::Bool(next)) => {
            let prev = base.no_gravity();
            base.set_bit_raw(SYNCED_BIT_NO_GRAVITY, next);
            Some(Value::Bool(prev))
        }
        (BASE_SLOT_POSE, Value::Id(next)) => {
            let prev = mem::replace(&mut base.pose, EntityPose::from_id(next));
            Some(Value::Id(prev.id()))
        }
        (BASE_SLOT_TICKS_FROZEN, Value::Int(next)) => {
            Some(Value::Int(mem::replace(&mut base.ticks_frozen, next)))
        }
        _ => None,
    }
}

/// Reads an unpacked plain class slot as its canonical wire value.
pub fn read_plain_slot<T: SlotValue>(slot: &T) -> SyncedWireValue {
    slot.to_wire()
}

/// Writes an unpacked plain class slot from a wire value, returning the previous value uncloned.
pub fn write_plain_slot<T: SlotValue>(
    slot: &mut T,
    value: SyncedWireValue,
) -> Option<SyncedWireValue> {
    let decoded = T::from_wire(value)?;
    Some(mem::replace(slot, decoded).into_wire())
}

/// Restores an identity slot snapshot without running effects or dirtying.
pub fn restore_identified_slot(target: IdentifiedSlotMut<'_>, was: SyncedSnapshotValue) {
    match (target, was) {
        (
            IdentifiedSlotMut::ItemStack(held),
            SyncedSnapshotValue::IdentifiedItem { value, identity },
        ) => {
            held.restore(value, identity);
        }
        (
            IdentifiedSlotMut::Particle(held),
            SyncedSnapshotValue::IdentifiedParticle { value, identity },
        ) => {
            held.restore(value, identity);
        }
        (
            IdentifiedSlotMut::Particles(held),
            SyncedSnapshotValue::IdentifiedParticles { value, identity },
        ) => {
            held.restore(value, identity);
        }
        _ => panic!("synced snapshot variant does not match identity slot type"),
    }
}

/// Abort path: restores a slot's value, identity and dirty flag with no equality check or effects.
pub fn restore_synced_slot<O: Occupant>(
    host: &mut dyn SyncedHost<O>,
    occupant: O,
    slot: u8,
    was: SyncedSnapshotValue,
    was_dirty: bool,
) {
    match was {
        SyncedSnapshotValue::Plain(value) => {
            host.write_plain(occupant, slot, value)
                .unwrap_or_else(|| missing_slot(slot));
        }
        other @ (SyncedSnapshotValue::IdentifiedItem { .. }
        | SyncedSnapshotValue::IdentifiedParticle { .. }
        | SyncedSnapshotValue::IdentifiedParticles { .. }) => {
            let target = host
                .identified_slot_mut(occupant, slot)
                .unwrap_or_else(|| missing_slot(slot));
            restore_identified_slot(target, other);
        }
    }
    host.set_dirty(occupant, slot, was_dirty);
}

/// One `Inverse::Synced` record: the slot's value, identity and dirt before the scope's first write.
#[derive(Clone, Debug, PartialEq)]
pub struct SyncedUndoEntry<O: Occupant> {
    pub occupant: O,
    pub slot: u8,
    pub was_dirty: bool,
    pub was: SyncedSnapshotValue,
}

impl<O: Occupant> SyncedUndoEntry<O> {
    /// Abort: no equality check, no effect, no dirty marking.
    pub fn undo(self, host: &mut dyn SyncedHost<O>) {
        restore_synced_slot(host, self.occupant, self.slot, self.was, self.was_dirty);
    }
}

/// What the level journal gives the writer; implemented on `LevelJournal` by the store.
pub trait SyncedJournalSink<O: Occupant> {
    fn is_open(&self) -> bool;
    fn already_captured(&mut self, occupant: O, slot: u8) -> bool;
    fn record_undo(&mut self, entry: SyncedUndoEntry<O>);
}

/// Object-safe typed slot projection over packed base, cold fields and unpacked class slots.
pub trait SyncedHost<O: Occupant> {
    /// `Some(true)` iff the occupant's kind lineage contains `class`; `None` when the occupant is gone.
    fn has_class(&self, occupant: O, class: ClassId) -> Option<bool>;
    /// Projects a plain slot (`EqRule::Equals`) by value without requiring an addressable `T`.
    fn read_plain(&self, occupant: O, index: u8) -> Option<SyncedWireValue>;
    /// Writes a plain slot by value, returning the previous wire value by move/copy.
    fn write_plain(
        &mut self,
        occupant: O,
        index: u8,
        value: SyncedWireValue,
    ) -> Option<SyncedWireValue>;
    /// Borrows an unpacked identity slot (`EqRule::Identity`) from class storage.
    fn identified_slot(&self, occupant: O, index: u8) -> Option<IdentifiedSlotRef<'_>>;
    /// Mutably borrows an unpacked identity slot (`EqRule::Identity`) from class storage.
    fn identified_slot_mut(&mut self, occupant: O, index: u8) -> Option<IdentifiedSlotMut<'_>>;
    fn is_dirty(&self, occupant: O, index: u8) -> bool;
    fn set_dirty(&mut self, occupant: O, index: u8, dirty: bool);
    fn journal(&mut self) -> Option<&mut dyn SyncedJournalSink<O>>;
    /// Runs the slot's `on_set` effects through the same edit, each recording its own inverse.
    fn run_on_set(&mut self, occupant: O, index: u8);
    /// Hears every write and decoded wire assignment (`bypass` for a held-value grant); restores never reach it.
    fn observe_write(&mut self, _occupant: O, _index: u8, _bypass: bool) {}
}

fn missing_slot(index: u8) -> ! {
    panic!("synced slot {index} is missing or holds another type")
}

pub fn slot_value<O: Occupant, T: SlotValue>(host: &dyn SyncedHost<O>, at: O, index: u8) -> T {
    host.read_plain(at, index)
        .and_then(T::from_wire)
        .unwrap_or_else(|| missing_slot(index))
}

pub fn identified_ref<O: Occupant, T: IdentitySlotValue>(
    host: &dyn SyncedHost<O>,
    at: O,
    index: u8,
) -> &Identified<T> {
    host.identified_slot(at, index)
        .and_then(T::from_slot_ref)
        .unwrap_or_else(|| missing_slot(index))
}

pub fn identified_mut<O: Occupant, T: IdentitySlotValue>(
    host: &mut dyn SyncedHost<O>,
    at: O,
    index: u8,
) -> &mut Identified<T> {
    host.identified_slot_mut(at, index)
        .and_then(T::from_slot_mut)
        .unwrap_or_else(|| missing_slot(index))
}

/// What one `SyncedMut` scope wrote: any slot write at all, and whether a held value was handed out in place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncedWriteSummary {
    pub wrote: bool,
    pub bypassed: bool,
}

pub struct SyncedMut<'a, O: Occupant> {
    host: &'a mut dyn SyncedHost<O>,
    at: O,
    summary: SyncedWriteSummary,
}

impl<'a, O: Occupant> SyncedMut<'a, O> {
    /// `None` when the occupant is gone.
    pub fn new(host: &'a mut dyn SyncedHost<O>, at: O) -> Option<Self> {
        host.has_class(at, ClassId::Entity)?;
        Some(Self {
            host,
            at,
            summary: SyncedWriteSummary::default(),
        })
    }

    pub fn occupant(&self) -> O {
        self.at
    }

    pub const fn summary(&self) -> SyncedWriteSummary {
        self.summary
    }

    pub const fn observed_write(&self) -> bool {
        self.summary.wrote
    }

    pub const fn observed_bypass(&self) -> bool {
        self.summary.bypassed
    }

    /// `Some` iff the occupant's kind lineage contains `C`.
    pub fn view<C: Class>(&mut self) -> Option<ViewMut<'_, O, C>> {
        if self.host.has_class(self.at, C::ID)? {
            Some(ViewMut {
                host: &mut *self.host,
                at: self.at,
                summary: &mut self.summary,
                _class: PhantomData,
            })
        } else {
            None
        }
    }
}

pub struct ViewMut<'a, O: Occupant, C: Class> {
    host: &'a mut dyn SyncedHost<O>,
    at: O,
    summary: &'a mut SyncedWriteSummary,
    _class: PhantomData<fn() -> C>,
}

impl<O: Occupant, C: Class> ViewMut<'_, O, C> {
    pub const fn observed_write(&self) -> bool {
        self.summary.wrote
    }

    pub const fn observed_bypass(&self) -> bool {
        self.summary.bypassed
    }

    pub fn get<T: SlotValue, D: Ancestor<C>>(&self, a: Accessor<T, D>) -> T {
        slot_value::<O, T>(&*self.host, self.at, a.index())
    }

    pub fn get_forced<T: SlotValue, D: Ancestor<C>>(&self, a: ForcedAccessor<T, D>) -> T {
        slot_value::<O, T>(&*self.host, self.at, a.index())
    }

    /// Vanilla `set(a, v)`: `Unchanged` when `v` equals the current value by Java `equals`.
    pub fn set<T: SlotValue, D: Ancestor<C>>(&mut self, a: Accessor<T, D>, v: T) -> Changed {
        self.write(a.index(), v, false)
    }

    /// Vanilla `set(a, v, true)`: no equality check, effects and dirt always.
    pub fn set_forced<T: SlotValue, D: Ancestor<C>>(&mut self, a: ForcedAccessor<T, D>, v: T) {
        self.write(a.index(), v, true);
    }

    pub fn get_identified<T: IdentitySlotValue, D: Ancestor<C>>(
        &self,
        a: IdentityAccessor<T, D>,
    ) -> &Identified<T> {
        identified_ref::<O, T>(&*self.host, self.at, a.index())
    }

    /// Vanilla `set` on an identity slot; the replaced value moves into the undo record uncloned.
    pub fn assign<T: IdentitySlotValue, D: Ancestor<C>>(
        &mut self,
        a: IdentityAccessor<T, D>,
        m: IdentityAssign<T>,
    ) -> Changed {
        let index = a.index();
        if !identified_ref::<O, T>(&*self.host, self.at, index).would_change(&m) {
            return Changed::Unchanged;
        }
        self.observe(index, false);
        let capture = self.begin_capture(index);
        let replaced = identified_mut::<O, T>(&mut *self.host, self.at, index).replace_with(m);
        if let (Some(was_dirty), Some((value, identity))) = (capture, replaced) {
            self.record(index, was_dirty, value.into_snapshot(identity));
        }
        self.finish(index);
        Changed::Changed
    }

    /// Vanilla in-place change of the held object: no comparison, no effect, no dirt, identity untouched.
    pub fn mutate_held<T: IdentitySlotValue, D: Ancestor<C>, R>(
        &mut self,
        a: IdentityAccessor<T, D>,
        f: impl FnOnce(&mut T) -> R,
    ) -> R {
        let index = a.index();
        self.observe(index, true);
        if let Some(was_dirty) = self.begin_capture(index) {
            let held = identified_ref::<O, T>(&*self.host, self.at, index);
            let was = held.value().to_snapshot(held.identity());
            self.record(index, was_dirty, was);
        }
        f(identified_mut::<O, T>(&mut *self.host, self.at, index).value_mut())
    }

    fn write<T: SlotValue>(&mut self, index: u8, value: T, forced: bool) -> Changed {
        if !forced {
            let current = slot_value::<O, T>(&*self.host, self.at, index);
            if T::java_eq(&value, &current) {
                return Changed::Unchanged;
            }
        }
        self.observe(index, false);
        let capture = self.begin_capture(index);
        let old = self
            .host
            .write_plain(self.at, index, value.into_wire())
            .unwrap_or_else(|| missing_slot(index));
        if let Some(was_dirty) = capture {
            self.record(index, was_dirty, SyncedSnapshotValue::Plain(old));
        }
        self.finish(index);
        Changed::Changed
    }

    fn observe(&mut self, index: u8, bypass: bool) {
        self.summary.wrote = true;
        self.summary.bypassed |= bypass;
        self.host.observe_write(self.at, index, bypass);
    }

    /// `Some(was_dirty)` iff a journal is open and this scope has not captured `(at, index)` yet.
    fn begin_capture(&mut self, index: u8) -> Option<bool> {
        let at = self.at;
        let was_dirty = self.host.is_dirty(at, index);
        let journal = self.host.journal()?;
        (journal.is_open() && !journal.already_captured(at, index)).then_some(was_dirty)
    }

    fn record(&mut self, index: u8, was_dirty: bool, was: SyncedSnapshotValue) {
        let at = self.at;
        let journal = self
            .host
            .journal()
            .expect("journal closed between capture check and record");
        journal.record_undo(SyncedUndoEntry {
            occupant: at,
            slot: index,
            was_dirty,
            was,
        });
    }

    fn finish(&mut self, index: u8) {
        self.host.run_on_set(self.at, index);
        self.host.set_dirty(self.at, index, true);
    }
}
