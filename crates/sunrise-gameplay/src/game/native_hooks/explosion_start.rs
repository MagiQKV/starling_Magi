use mod_api::ExplosionStart;

/// The hook points. Each does nothing in Sunrise.
impl crate::game::ServerGame<'_> {
    /// A server explosion is about to happen (`ExplosionEvent.Start`, in
    /// `ServerLevel.explode` before `ServerExplosion.explode`): every one,
    /// TNT, creepers, beds and anchors, fireballs, withers, end crystals and
    /// wind bursts. Set `cancel` and nothing of it happens: no blocks, no
    /// damage or knockback, no sound, particles or game event. Before
    /// `explosion_prime`, which a cancel skips. Server-side.
    pub(in crate::game) fn native_explosion_start(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        explosion: &ExplosionStart<'_>,
        cancel: &mut bool,
    ) {
        self.fire_explosion_start(lp, explosion, cancel);
    }
}
