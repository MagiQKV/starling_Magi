use sunrise_world::registry::BlockStateId;

impl crate::game::ServerGame<'_> {
    /// `Block.isPossibleToRespawnInThis` for a forced respawn column.
    pub(in crate::game) fn native_is_possible_to_respawn_in(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        state: BlockStateId,
        answer: &mut Option<bool>,
    ) {
        self.fire_is_possible_to_respawn_in(lp, state, answer);
    }
}
