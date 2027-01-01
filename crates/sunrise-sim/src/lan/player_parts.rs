//! One player's item state as lent by its record, and the stores that lend it.
use super::{ModeParts, ModePartsRef, PlayerKey, guest::Guest};
use crate::items::ItemStack;
use sunrise_items::equipment::Equipment;

pub const INVENTORY_SLOTS: usize = 36;
pub const ENDER_SLOTS: usize = 27;

pub struct ItemsMut<'a> {
    pub inventory: &'a mut Vec<Option<ItemStack>>,
    pub armor: &'a mut [Option<ItemStack>; 4],
    pub offhand: &'a mut Option<ItemStack>,
    pub equipment: &'a mut Equipment,
    pub carried: &'a mut Option<ItemStack>,
}

#[derive(Clone, Copy)]
pub struct ItemsRef<'a> {
    pub inventory: &'a [Option<ItemStack>],
    pub armor: &'a [Option<ItemStack>; 4],
    pub offhand: &'a Option<ItemStack>,
    pub equipment: &'a Equipment,
    pub carried: &'a Option<ItemStack>,
}

/// One player's item state, wherever its record lives (slot or turn boxes).
pub struct PlayerParts<'a> {
    pub items: ItemsMut<'a>,
    pub selected: &'a mut usize,
    pub craft2: &'a mut [Option<ItemStack>; 4],
    pub craft2_result: &'a mut Option<ItemStack>,
    pub inactive_inventory_carried: &'a mut Option<ItemStack>,
    pub ender: &'a mut Vec<Option<ItemStack>>,
}

#[derive(Clone, Copy)]
pub struct PlayerPartsRef<'a> {
    pub items: ItemsRef<'a>,
    pub selected: usize,
    pub craft2: &'a [Option<ItemStack>; 4],
    pub craft2_result: &'a Option<ItemStack>,
    pub inactive_inventory_carried: &'a Option<ItemStack>,
    pub ender: &'a [Option<ItemStack>],
}

impl<'a> PlayerParts<'a> {
    pub fn reborrow(&mut self) -> PlayerParts<'_> {
        PlayerParts {
            items: ItemsMut {
                inventory: &mut *self.items.inventory,
                armor: &mut *self.items.armor,
                offhand: &mut *self.items.offhand,
                equipment: &mut *self.items.equipment,
                carried: &mut *self.items.carried,
            },
            selected: &mut *self.selected,
            craft2: &mut *self.craft2,
            craft2_result: &mut *self.craft2_result,
            inactive_inventory_carried: &mut *self.inactive_inventory_carried,
            ender: &mut *self.ender,
        }
    }

    pub fn view(&self) -> PlayerPartsRef<'_> {
        PlayerPartsRef {
            items: ItemsRef {
                inventory: self.items.inventory.as_slice(),
                armor: &*self.items.armor,
                offhand: &*self.items.offhand,
                equipment: &*self.items.equipment,
                carried: &*self.items.carried,
            },
            selected: *self.selected,
            craft2: &*self.craft2,
            craft2_result: &*self.craft2_result,
            inactive_inventory_carried: &*self.inactive_inventory_carried,
            ender: self.ender.as_slice(),
        }
    }

    pub fn set_menu_slot(&mut self, slot: usize, item: Option<ItemStack>) {
        match slot {
            0 => *self.craft2_result = item,
            1..=4 => self.craft2[slot - 1] = item,
            5..=8 => self.items.armor[slot - 5] = item,
            9..=35 => self.items.inventory[slot] = item,
            36..=44 => self.items.inventory[slot - 36] = item,
            45 => *self.items.offhand = item,
            _ => {}
        }
    }

    /// `Player.remove` removes both menus, dropping both cursors.
    pub fn take_menu_cursors(
        &mut self,
    ) -> std::iter::Flatten<std::array::IntoIter<Option<ItemStack>, 2>> {
        [
            self.inactive_inventory_carried.take(),
            self.items.carried.take(),
        ]
        .into_iter()
        .flatten()
    }
}

impl<'a> PlayerPartsRef<'a> {
    /// Slot `slot` of the inventory menu: 0 result, 1..=4 grid, 5..=8 armor, 9..=44 main and hotbar, 45 off hand.
    pub fn menu_slot(&self, slot: usize) -> Option<ItemStack> {
        match slot {
            0 => self.craft2_result.clone(),
            1..=4 => self.craft2[slot - 1].clone(),
            5..=8 => self.items.armor[slot - 5].clone(),
            9..=35 => self.items.inventory.get(slot).cloned().flatten(),
            36..=44 => self.items.inventory.get(slot - 36).cloned().flatten(),
            45 => self.items.offhand.clone(),
            _ => None,
        }
    }

    pub fn main_hand(&self) -> Option<&'a ItemStack> {
        self.items
            .inventory
            .get(self.selected)
            .and_then(Option::as_ref)
    }
}

/// Lends player records by key. `None` = stale key, or a record this store cannot reach.
pub trait PlayerRecords {
    fn parts(&mut self, key: PlayerKey) -> Option<PlayerParts<'_>>;
    fn view(&self, key: PlayerKey) -> Option<PlayerPartsRef<'_>>;
    /// Mode, abilities, permission, sleep and respawn fields of one record.
    fn mode_parts(&mut self, key: PlayerKey) -> Option<ModeParts<'_>>;
    fn mode_view(&self, key: PlayerKey) -> Option<ModePartsRef<'_>>;
    /// The record header's attachment map, which stays put while the boxes move.
    fn attachments(
        &self,
        key: PlayerKey,
    ) -> Option<&sunrise_mod_runtime::attachments::ResidentAttachments>;
}

/// A guest row together with its record: the read shape for menus, reach and mod reads.
#[derive(Clone, Copy)]
pub struct GuestView<'a> {
    pub row: &'a Guest,
    pub player: PlayerPartsRef<'a>,
}

impl std::ops::Deref for GuestView<'_> {
    type Target = Guest;

    fn deref(&self) -> &Guest {
        self.row
    }
}

impl crate::menu::MenuGuest for GuestView<'_> {
    fn uuid(&self) -> u128 {
        self.row.uuid
    }

    fn native_menu(&self) -> &[Option<ItemStack>] {
        &self.row.native_menu
    }

    fn inventory(&self) -> &[Option<ItemStack>] {
        self.player.items.inventory
    }

    fn armor(&self) -> &[Option<ItemStack>; 4] {
        self.player.items.armor
    }

    fn offhand(&self) -> &Option<ItemStack> {
        self.player.items.offhand
    }
}

pub(crate) const NO_RECORD: &str = "a listed guest row has a reachable player record";
