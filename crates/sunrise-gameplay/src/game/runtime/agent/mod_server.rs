use crate::game::ServerGame;

impl ServerGame<'_> {
    #[inline(always)]
    pub(in crate::game) fn shield_cooldown(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> u32 {
        lp.pl.shield_cooldown
    }
}
