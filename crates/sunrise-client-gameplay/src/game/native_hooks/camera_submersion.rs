#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// `Camera.getFluidInCamera`: the fog type at `camera`, after `state_at_viewpoint`; the mods
    /// may replace it.
    pub(in crate::game) fn native_camera_submersion(
        &self,
        lp: &crate::game::ClientTurn,
        camera: [f64; 3],
        fog_type: &mut mod_api::client::fog::FogType,
    ) {
        self.fire_camera_submersion(lp, camera, fog_type);
    }
}
