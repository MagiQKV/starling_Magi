use crate::game::ServerGame;
use sunrise_game_data::Result;

impl ServerGame<'_> {
    /// `sunrise-ctl save` and `save-all`.
    pub(in crate::game) fn control_save(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        all: bool,
    ) -> Result<()> {
        if all {
            let keys: Vec<_> = lp.common.lv.world.chunks.keys().copied().collect();
            lp.common.lv.world.modified.extend(keys);
        }
        self.save_game(lp)
    }
}
