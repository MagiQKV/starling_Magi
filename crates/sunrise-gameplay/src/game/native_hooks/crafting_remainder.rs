use sunrise_items::items::ItemStack;

impl crate::game::ServerGame<'_> {
    /// Per-stack ingredient and fuel remainder, initialized from item data.
    pub(in crate::game) fn native_crafting_remainder(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        stack: mod_api::ItemStackView<'_>,
        remainder: &mut Option<ItemStack>,
    ) {
        self.fire_crafting_remainder(lp, stack, remainder);
    }
}
