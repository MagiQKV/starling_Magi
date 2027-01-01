use crate::game::ServerGame;
use sunrise_gameplay_common::game::lan_menu_data::GuestStation;
use sunrise_gameplay_common::game::stations_common::Kind as StationKind;
use sunrise_level::containers::BlockEntity;

impl ServerGame<'_> {
    /// `LecternMenu.stillValid` (`Container.stillValidBlockEntity`): the block
    /// entity still holds a book and the guest is within the interaction
    /// range and its buffer.
    pub(in crate::game) fn lan_lectern_valid(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        g: &sunrise_sim::lan::guest::Guest,
        key: (i32, i32, i32),
    ) -> bool {
        matches!(
            lp.common.lv.world.block_entities.get(&key),
            Some(BlockEntity::Lectern(l)) if l.book.is_some()
        ) && self.live_guest_view(lp, g).within_interaction_range(
            &self.loop_context,
            [key.0, key.1, key.2],
            4.0,
        )
    }
    /// How many slots of its own the guest's open station menu has before the
    /// player's inventory (`slot_count - 36`), if one is open.
    pub(in crate::game::server_side) fn lan_station_own_slots(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        conn: u32,
    ) -> Option<usize> {
        let gs = self.guest_menus(lp, conn)?.station.as_ref()?;
        Some(gs.menu.slot_count() - 36)
    }
    /// A station menu's `stillValid`: its block is still that station and the
    /// guest is within `isWithinBlockInteractionRange(pos, 4)`.
    pub fn lan_station_valid(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        g: &sunrise_sim::lan::guest::Guest,
        gs: &GuestStation,
    ) -> bool {
        let [x, y, z] = gs.pos;
        let name = &self
            .common
            .res
            .facts()
            .get(lp.common.lv.world.block(x, y, z))
            .name;
        StationKind::from_block(name) == Some(gs.kind)
            && self.live_guest_view(lp, g).within_interaction_range(
                &self.common.loop_context,
                gs.pos,
                4.0,
            )
    }
}
