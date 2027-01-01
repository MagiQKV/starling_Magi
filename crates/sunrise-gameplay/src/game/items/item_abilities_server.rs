use crate::game::ServerGame;
use sunrise_gameplay_common::game::item_abilities::*;

impl ServerGame<'_> {
    /// Whether the held stack shears a mob (`shears_harvest`): shears, or a stack whose
    /// item parts let it.
    pub(in crate::game) fn held_shears(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        ability: &str,
    ) -> bool {
        self.common
            .held(&lp.common)
            .is_some_and(|stack| self.stack_shears(lp, stack, ability))
    }
}
