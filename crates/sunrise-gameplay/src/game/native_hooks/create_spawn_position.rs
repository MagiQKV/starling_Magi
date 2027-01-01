/// The hook points. Each does nothing in Sunrise.
impl crate::game::ServerGame<'_> {
    /// Before a new server level selects its initial world spawn
    /// (NeoForge's `LevelEvent.CreateSpawnPosition`).
    pub(in crate::game) fn native_create_spawn_position(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        position: &mut [i32; 3],
        rotation: &mut [f32; 2],
        cancel: &mut bool,
    ) {
        self.fire_create_spawn_position(lp, position, rotation, cancel);
    }
}
