//! `CatSpawner`: every 1200 ticks a cat may appear near a random player, in a village with enough occupied beds or inside a swamp hut.
use super::Dim;

impl crate::game::ServerGame<'_> {
    /// `CatSpawner.tick` (the overworld's custom spawner).
    pub(in crate::game::server_side) fn tick_cat_spawner(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if lp.common.lv.dim() != Dim::Overworld || !self.server.cat.due() {
            return;
        }
        sunrise_gameplay::cat_spawner::spawn_near_player(&mut crate::game::server_side::ServerAt {
            g: &mut *self,
            lp: &mut *lp,
        });
    }
}
