impl crate::game::ServerGame<'_> {
    pub(in crate::game) fn native_recipe_sources(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: u128,
        menu: &str,
        pos: [i32; 3],
        sources: &mut Vec<[i32; 3]>,
    ) {
        self.fire_recipe_sources(lp, player, menu, pos, sources);
    }
}
