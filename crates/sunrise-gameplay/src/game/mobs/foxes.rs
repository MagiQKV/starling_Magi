//! Foxes and dolphins on the game side: what they take from the ground and where they walk to for it.
use crate::game::ServerGame;

impl ServerGame<'_> {
    /// `Fox.ALLOWED_ITEMS` and the looting block of `Mob.aiStep` for foxes, once a tick.
    pub(in crate::game) fn tick_foxes(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        sunrise_gameplay::foxes::tick_foxes(&mut crate::game::server_side::ServerAt {
            g: &mut *self,
            lp: &mut *lp,
        });
    }
    /// `Dolphin.pickUpItem` in `Mob.aiStep`'s looting block and the item `Dolphin.MoveToItemGoal` swims to.
    pub(in crate::game) fn tick_dolphins(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        sunrise_gameplay::foxes::tick_dolphins(&mut crate::game::server_side::ServerAt {
            g: &mut *self,
            lp: &mut *lp,
        });
    }
}
