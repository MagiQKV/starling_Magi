impl crate::game::ServerGame<'_> {
    /// `BlockTransformer.TransformParticle.send`: its level event.
    pub(in crate::game) fn transform_particle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        particle: &str,
        pos: [i32; 3],
    ) {
        let source = self
            .server
            .players
            .actor_uuid()
            .map(sunrise_world::level::LevelEventPlayer);
        match particle {
            "scrape" => self.level_event_from(lp, source, 3005, pos, 0),
            "wax_on" => self.level_event_from(lp, source, 3003, pos, 0),
            "wax_off" => self.level_event_from(lp, source, 3004, pos, 0),
            _ => {}
        }
    }
}
