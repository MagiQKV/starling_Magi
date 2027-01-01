//! `EntityEquipment`: the stack in each `EquipmentSlot` of a living entity,
//! and its `equipment` compound (`EntityEquipment.CODEC`). A mob keeps all
//! eight slots here; the host player and LAN guests keep body and saddle,
//! and all of them save through it.
use crate::item_nbt::{item_from_nbt, item_to_nbt};
use crate::items::ItemStack;
use sunrise_core::nbt::{Compound, Tag};

/// The slot names of the compound, by `EquipmentSlot` ordinal.
pub const SLOT_NAMES: [&str; 8] = [
    "mainhand", "offhand", "feet", "legs", "chest", "head", "body", "saddle",
];
/// The ordinals of `EquipmentSlot`.
pub const MAINHAND: usize = 0;
pub const OFFHAND: usize = 1;
pub const FEET: usize = 2;
pub const LEGS: usize = 3;
pub const CHEST: usize = 4;
pub const HEAD: usize = 5;
pub const BODY: usize = 6;
pub const SADDLE: usize = 7;
/// The armour slots, head to feet.
pub const ARMOR: [usize; 4] = [HEAD, CHEST, LEGS, FEET];

/// A stack for each `EquipmentSlot`, indexed by ordinal. A player holder keeps
/// only body and saddle here: its hands, armor and inventory live in the
/// player's own fields.
#[derive(Clone, Debug, Default)]
pub struct Equipment {
    slots: [Option<ItemStack>; 8],
    /// How many times a slot has been handed out for writing: a token for a caller that must
    /// know whether a hook wrote the slots while it was away, even with the value it held.
    writes: u64,
}

/// Two equipments are equal by their stacks, however often they were written.
impl PartialEq for Equipment {
    fn eq(&self, other: &Self) -> bool {
        self.slots == other.slots
    }
}

impl Equipment {
    /// The number of writes the slots have taken, `set`, `take_all` and `IndexMut` included.
    pub fn writes(&self) -> u64 {
        self.writes
    }
    pub fn get(&self, slot: usize) -> Option<&ItemStack> {
        self.slots.get(slot)?.as_ref()
    }
    /// Puts `stack` in `slot` (`EntityEquipment.set`); false for a slot out
    /// of range.
    pub fn set(&mut self, slot: usize, stack: Option<ItemStack>) -> bool {
        self.writes = self.writes.wrapping_add(1);
        match self.slots.get_mut(slot) {
            Some(cell) => {
                *cell = stack;
                true
            }
            None => false,
        }
    }
    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }
    /// Empties every slot and returns what they held, in slot order.
    pub fn take_all(&mut self) -> impl Iterator<Item = ItemStack> + '_ {
        self.writes = self.writes.wrapping_add(1);
        self.slots.iter_mut().filter_map(Option::take)
    }
    pub fn iter(&self) -> std::slice::Iter<'_, Option<ItemStack>> {
        self.slots.iter()
    }
    /// `EntityEquipment.CODEC` read: the slots of an `equipment` compound.
    pub fn read(tag: &Tag) -> Self {
        let mut out = Self::default();
        for (cell, name) in out.slots.iter_mut().zip(SLOT_NAMES) {
            *cell = tag.get(name).and_then(item_from_nbt);
        }
        out
    }
    /// `EntityEquipment.CODEC` write: None when nothing is equipped, as
    /// `LivingEntity.addAdditionalSaveData` omits the key then.
    pub fn write(&self, items: &crate::items::Items) -> Option<Tag> {
        let mut compound = Compound::new();
        for (slot, stack) in self.slots.iter().enumerate() {
            put(&mut compound, slot, stack.as_ref(), items);
        }
        (!compound.is_empty()).then_some(Tag::Compound(compound))
    }
    /// Sets the `equipment` key of an entity's save compound from `write`,
    /// removing a stale one when nothing is equipped.
    pub fn store(&self, entity: &mut Compound, items: &crate::items::Items) {
        match self.write(items) {
            Some(tag) => {
                entity.insert("equipment".into(), tag);
            }
            None => {
                entity.remove(&"equipment".into());
            }
        }
    }
}
impl std::ops::Index<usize> for Equipment {
    type Output = Option<ItemStack>;
    fn index(&self, slot: usize) -> &Self::Output {
        &self.slots[slot]
    }
}
impl std::ops::IndexMut<usize> for Equipment {
    fn index_mut(&mut self, slot: usize) -> &mut Self::Output {
        self.writes = self.writes.wrapping_add(1);
        &mut self.slots[slot]
    }
}
impl IntoIterator for Equipment {
    type Item = Option<ItemStack>;
    type IntoIter = std::array::IntoIter<Option<ItemStack>, 8>;
    fn into_iter(self) -> Self::IntoIter {
        self.slots.into_iter()
    }
}
impl From<[Option<ItemStack>; 8]> for Equipment {
    fn from(slots: [Option<ItemStack>; 8]) -> Self {
        Self { slots, writes: 0 }
    }
}

/// Sets or clears one slot of an `equipment` compound.
fn put(
    compound: &mut Compound,
    slot: usize,
    stack: Option<&ItemStack>,
    items: &crate::items::Items,
) {
    let name = SLOT_NAMES[slot];
    // `EntityEquipment.CODEC` leaves out an empty stack (`ItemStack.isEmpty`: air or a count
    // of zero), so a zero-count slot never reloads as an item.
    match stack.filter(|stack| stack.count > 0 && &*stack.item != "minecraft:air") {
        Some(stack) => {
            compound.insert(name.into(), item_to_nbt(stack, items));
        }
        None => {
            compound.remove(&name.into());
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_compound_round_trips_and_omits_empty_slots() {
        let mut e = Equipment::default();
        assert!(e.write(&crate::items::Items::empty()).is_none());
        let mut saddle = ItemStack::new("minecraft:saddle", 1);
        saddle.damage = 2;
        assert!(e.set(SADDLE, Some(saddle)));
        assert!(e.set(BODY, Some(ItemStack::new("minecraft:iron_horse_armor", 1))));
        assert!(!e.set(8, None));
        let tag = e.write(&crate::items::Items::empty()).unwrap();
        assert!(tag.get("head").is_none() && tag.get("saddle").is_some());
        assert_eq!(Equipment::read(&tag), e);
        assert_eq!(e.take_all().count(), 2);
        assert!(e.is_empty());
    }

    #[test]
    fn a_zero_count_or_air_slot_is_left_out() {
        let items = crate::items::Items::empty();
        let mut e = Equipment::default();
        assert!(e.set(MAINHAND, Some(ItemStack::new("minecraft:trident", 0))));
        assert!(e.set(OFFHAND, Some(ItemStack::new("minecraft:air", 1))));
        assert!(e.write(&items).is_none());
        assert!(e.set(HEAD, Some(ItemStack::new("minecraft:diamond_helmet", 1))));
        let tag = e.write(&items).unwrap();
        assert!(tag.get("mainhand").is_none() && tag.get("offhand").is_none());
        assert!(tag.get("head").is_some());
    }
}
