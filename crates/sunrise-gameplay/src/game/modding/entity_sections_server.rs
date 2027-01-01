use crate::game::ServerGame;

impl ServerGame<'_> {
    /// The projectiles tick ([`Game::tick_projectiles_now`]), and each one's move is filed.
    pub fn tick_projectiles(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> super::Result<()> {
        self.tick_projectiles_now(lp)
    }

    /// `Entity.teleport` placed as `/tp` places it ([`Game::place_teleport_in_level`]), then filed
    /// and told as one position update (`/tp`, a mob's ender pearl).
    pub fn place_teleport_filed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: super::commands::Target,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
        relative: [bool; 3],
        turn_riders: bool,
    ) -> Option<[f64; 3]> {
        let from = self.place_teleport_in_level(lp, t, pos, rotation, relative, turn_riders);
        if let (Some(entity), Some(to)) =
            (self.network_entity_id(lp, t), self.target_position(lp, t))
        {
            self.entity_section_moved(lp, entity as u32, from, to);
        }
        from
    }

    pub(in crate::game) fn server_pick_section_move(&mut self, _id: u32, _to: [f64; 3]) {}

    pub(in crate::game) fn server_pick_section_sync_moved_id(&mut self, _id: u32) {}

    pub(in crate::game) fn server_pick_section_remove(&mut self, _id: u32) {}
}

use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;
