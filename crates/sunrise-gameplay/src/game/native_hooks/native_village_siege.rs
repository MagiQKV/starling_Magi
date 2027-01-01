/// The hook points. Each does nothing in Sunrise.
impl crate::game::ServerGame<'_> {
    /// A village siege found a spawn position on the server. Set `canceled`
    /// to stop the siege. There is one siege per dimension.
    /// 389.
    pub(in crate::game) fn native_village_siege(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dimension: &str,
        player: u128,
        attempted_pos: [f64; 3],
        canceled: &mut bool,
    ) {
        self.fire_village_siege(lp, dimension, player, attempted_pos, canceled);
    }
}
