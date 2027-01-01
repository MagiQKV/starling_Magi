//! `WanderingTraderSpawner`: every 1200 ticks the spawn delay counts down;
//! when it runs out a trader may appear near the player (or the nearest
//! bell), bringing two llamas on leads, and wanders off after two days.
use super::Dim;
use sunrise_gameplay::wandering_trader::{TraderLevel, roll};

impl crate::game::ServerGame<'_> {
    fn trader_rel() -> sunrise_sim::save::root::RelPath {
        crate::game::server_side::world_session::rel("data/minecraft/wandering_trader.dat")
    }
    fn load_trader_data(&mut self) {
        if self.server.trader.is_loaded() {
            return;
        }
        let tag = self.read_world_dat(&Self::trader_rel());
        self.server
            .trader
            .load(tag.as_ref().and_then(|t| t.get("data")));
    }
    pub(in crate::game::server_side) fn save_wandering_trader(&mut self) {
        let Some(tag) = self.server.trader.to_save() else {
            return;
        };
        if self.write_world_dat(&Self::trader_rel(), tag).is_ok() {
            self.server.trader.saved();
        }
    }
    /// `WanderingTraderSpawner.tick`.
    pub(in crate::game::server_side) fn tick_wandering_trader(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if lp.common.lv.dim() != Dim::Overworld
            || !self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::SPAWN_WANDERING_TRADERS)
        {
            return;
        }
        self.load_trader_data();
        let Some(chance) = self.server.trader.due() else {
            return;
        };
        let mut random = self.server.trader.take_random();
        let appeared = roll(
            &mut crate::game::server_side::ServerAt {
                g: &mut *self,
                lp: &mut *lp,
            },
            &mut random,
            chance,
        );
        self.server.trader.restore_random(random);
        if appeared {
            self.server.trader.spawned();
        }
    }
}
impl TraderLevel for crate::game::server_side::ServerAt<'_, '_> {
    fn motion_top(&self, x: i32, z: i32) -> i32 {
        sunrise_gameplay_common::game::CommonGame::motion_top(self.g, &self.lp.common, x, z)
    }
    fn chunk_biome_has(&self, tag: &str, pos: [i32; 3]) -> bool {
        self.lp
            .common
            .lv
            .world
            .biome_name_at(
                self.lp.lv.streaming.biome_zoom,
                self.g.common.res.biomes(),
                pos[0],
                pos[1],
                pos[2],
            )
            .is_some_and(|name| self.g.common.res.mob_data().biome_has(tag, name))
    }
}
