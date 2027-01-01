use crate::game::ServerGame;

impl ServerGame<'_> {
    pub(in crate::game) fn server_update_spawner_display(&mut self, _key: (i32, i32, i32)) -> bool {
        false
    }

    /// `PlayerList.isOp` for the player acting now: their record's permission level.
    pub(in crate::game) fn acting_player_is_op(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> bool {
        lp.pl.permission > 0
    }
}
