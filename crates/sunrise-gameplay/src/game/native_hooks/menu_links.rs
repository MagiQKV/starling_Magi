impl crate::game::ServerGame<'_> {
    pub(in crate::game) fn native_menu_links(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: u128,
        menu: &str,
        pos: [i32; 3],
        links: &mut Vec<[i32; 3]>,
    ) {
        self.fire_menu_links(lp, player, menu, pos, links);
    }
}
