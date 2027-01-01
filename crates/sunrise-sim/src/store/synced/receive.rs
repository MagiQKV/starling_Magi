use super::identity::{IdentityAssign, IdentitySlotValue};
use super::types::{Identified, SlotValue, SyncedHeader};
use sunrise_protocol::entity_data::Value;

/// Slots 0..8 live in the base byte; slot `8 + b` is bit `b` of the header.
pub const BASE_SLOT_COUNT: u8 = 8;

pub type SyncedWireValue = Value;

#[derive(Clone, Debug, PartialEq)]
pub struct WireSyncedEntry {
    pub index: u8,
    pub serializer: i32,
    pub value: SyncedWireValue,
}

impl WireSyncedEntry {
    pub fn of<T: SlotValue>(index: u8, serializer: i32, value: &T) -> Self {
        Self {
            index,
            serializer,
            value: value.to_wire(),
        }
    }

    pub fn of_identified<T: IdentitySlotValue>(
        index: u8,
        serializer: i32,
        slot: &Identified<T>,
    ) -> Self {
        Self::of(index, serializer, slot.value())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiveError {
    SerializerMismatch {
        index: u8,
        expected: i32,
        got: i32,
    },
    UnknownSlot(u8),
    /// The value's wire shape does not decode into the slot's type.
    ValueMismatch(u8),
}

/// Vanilla `assignValues` hooks: `on_assign` per entry in packet order with access to the just-written target, then `on_batch_end` once.
pub trait ReceiveCallbacks<T: SyncedReceiveTarget + ?Sized> {
    fn on_assign(&mut self, target: &mut T, index: u8);
    fn on_batch_end(&mut self, target: &mut T);
}

/// The replica a packet writes into; the layout answers for the index and serializer.
pub trait SyncedReceiveTarget {
    fn serializer_of(&self, index: u8) -> Option<i32>;
    /// Stores with no equality check; `false` when `value` does not decode into the slot.
    fn assign_wire(&mut self, index: u8, value: SyncedWireValue) -> bool;
}

pub fn assign_wire_plain<T: SlotValue>(slot: &mut T, value: SyncedWireValue) -> bool {
    match T::from_wire(value) {
        Some(decoded) => {
            *slot = decoded;
            true
        }
        None => false,
    }
}

/// A decoded empty value is the interned constant; every other decoded value is a new object.
pub fn assign_wire_identified<T: IdentitySlotValue>(
    slot: &mut Identified<T>,
    value: SyncedWireValue,
) -> bool {
    match T::from_wire(value) {
        Some(decoded) => {
            let assign = if decoded.is_canonical_copy() {
                IdentityAssign::CanonicalDefault
            } else {
                IdentityAssign::Distinct(decoded)
            };
            slot.replace_with(assign);
            true
        }
        None => false,
    }
}

/// Vanilla `assignValues`: entries strictly in packet order, `on_assign` after each even when the value is equal.
pub fn apply_entity_data<R, C>(
    target: &mut R,
    entries: impl IntoIterator<Item = WireSyncedEntry>,
    callbacks: &mut C,
) -> Result<(), ReceiveError>
where
    R: SyncedReceiveTarget + ?Sized,
    C: ReceiveCallbacks<R> + ?Sized,
{
    for entry in entries {
        let index = entry.index;
        let expected = target
            .serializer_of(index)
            .ok_or(ReceiveError::UnknownSlot(index))?;
        if expected != entry.serializer {
            return Err(ReceiveError::SerializerMismatch {
                index,
                expected,
                got: entry.serializer,
            });
        }
        if !target.assign_wire(index, entry.value) {
            return Err(ReceiveError::ValueMismatch(index));
        }
        callbacks.on_assign(target, index);
    }
    callbacks.on_batch_end(target);
    Ok(())
}

pub trait SyncedPackSource {
    fn entry(&self, index: u8) -> Option<WireSyncedEntry>;
    /// `None` when the kind has no slot at `index`.
    fn is_default(&self, index: u8) -> Option<bool>;
}

pub fn slot_is_default<T: SlotValue>(value: &T, default_val: &T) -> bool {
    T::java_eq(default_val, value)
}

pub fn identified_is_default<T: IdentitySlotValue>(slot: &Identified<T>, default_val: &T) -> bool {
    slot.is_set_to_default(default_val)
}

/// Dirty slot indices in index order: base bits 0..8, then header bits as slots 8..72.
#[derive(Clone, Copy, Debug)]
pub struct DirtyIndices {
    base: u8,
    header: u64,
}

pub fn dirty_indices(base_dirty: u8, header: SyncedHeader) -> DirtyIndices {
    DirtyIndices {
        base: base_dirty,
        header: header.dirty,
    }
}

impl Iterator for DirtyIndices {
    type Item = u8;

    fn next(&mut self) -> Option<u8> {
        if self.base != 0 {
            let bit = self.base.trailing_zeros() as u8;
            self.base &= self.base - 1;
            return Some(bit);
        }
        if self.header != 0 {
            let bit = self.header.trailing_zeros() as u8;
            self.header &= self.header - 1;
            return Some(BASE_SLOT_COUNT + bit);
        }
        None
    }
}

fn entry_at(src: &(impl SyncedPackSource + ?Sized), index: u8) -> WireSyncedEntry {
    src.entry(index)
        .unwrap_or_else(|| panic!("synced slot {index} has no entry to pack"))
}

/// Vanilla `packDirty`: the dirty slots in index order; the caller clears the dirt afterwards.
pub fn pack_dirty(
    base_dirty: u8,
    header: SyncedHeader,
    src: &(impl SyncedPackSource + ?Sized),
    out: &mut Vec<WireSyncedEntry>,
) {
    out.extend(dirty_indices(base_dirty, header).map(|index| entry_at(src, index)));
}

/// Vanilla `packNonDefault`: every slot of `indices` (ascending) not set to its constructor default.
pub fn pack_non_default(
    indices: impl IntoIterator<Item = u8>,
    src: &(impl SyncedPackSource + ?Sized),
    out: &mut Vec<WireSyncedEntry>,
) {
    for index in indices {
        let default = src
            .is_default(index)
            .unwrap_or_else(|| panic!("synced slot {index} has no default to compare"));
        if !default {
            out.push(entry_at(src, index));
        }
    }
}
