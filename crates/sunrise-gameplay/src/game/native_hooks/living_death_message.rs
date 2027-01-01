use sunrise_game_data::text::Text;

impl crate::game::ServerGame<'_> {
    /// A tamed mob's owner message, after eligibility and message construction.
    pub(in crate::game) fn native_living_death_message(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: u32,
        kind: &str,
        message: &mut Option<Text>,
    ) {
        self.fire_living_death_message(lp, entity, kind, message);
    }
}
