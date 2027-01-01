use sunrise_core::equipment_slot::EquipmentSlot;
use sunrise_items::items::ItemStack;
use sunrise_sim::first_person_sim::Hand;

/// The hook points. Each does nothing in Sunrise.
#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// `IItemExtension.shouldCauseReequipAnimation`: client hook letting `old`'s parts override vanilla's `reequip` answer.
    #[inline(never)]
    pub(in crate::game) fn native_should_cause_reequip_animation(
        &self,
        lp: &crate::game::ClientTurn,
        stack: &ItemStack,
        old: &ItemStack,
        hand: Hand,
        slot: EquipmentSlot,
        slot_changed: bool,
        reequip: &mut bool,
    ) {
        self.fire_should_cause_reequip_animation(lp, stack, old, hand, slot, slot_changed, reequip);
    }
}
