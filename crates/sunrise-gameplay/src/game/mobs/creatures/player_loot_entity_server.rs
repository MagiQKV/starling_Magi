impl crate::game::ServerGame<'_> {
    /// `Player.getLuck`: the luck attribute (the Luck and Bad Luck effects).
    pub(in crate::game) fn acting_luck(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> f32 {
        lp.common
            .pl
            .player
            .as_mut()
            .and_then(|p| p.attribute("minecraft:luck").ok())
            .unwrap_or(0.0) as f32
    }
}
