use crate::game::ServerGame;

impl ServerGame<'_> {
    /// `ItemStack.useOn`'s adventure gate for the held item.
    pub(in crate::game) fn may_use_on(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        clicked: [i32; 3],
    ) -> bool {
        self.may_build(lp) || self.can_place_on_in_adventure(lp, clicked)
    }
}

use sunrise_gameplay_common::game::game_mode_common::GameModeCommonGameExt1 as _;
