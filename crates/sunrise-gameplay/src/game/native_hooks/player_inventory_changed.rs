use sunrise_items::items::ItemStack;

impl crate::game::ServerGame<'_> {
    pub(in crate::game) fn native_player_inventory_changed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: u128,
        stacks: &[Option<ItemStack>],
    ) {
        self.fire_player_inventory_changed(lp, player, stacks);
    }
}
