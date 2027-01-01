#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    #[cfg(test)]
    pub(in crate::game) fn texture_atlases_stitched(&mut self, lp: &mut crate::game::ClientTurn) {
        for atlas in [mod_api::TextureAtlas::Blocks, mod_api::TextureAtlas::Gui] {
            self.native_texture_atlas_stitched(lp, atlas);
        }
    }

    /// Atlas `atlas` was stitched and published: its sprites can be looked up.
    pub(in crate::game) fn native_texture_atlas_stitched(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        atlas: mod_api::TextureAtlas,
    ) {
        mod_api::dispatch_texture_atlas_stitched(
            |call| {
                self.storage_scope(lp, |game, lp, _| {
                    let commit = call(&mut crate::game::client_side::ClientAt {
                        g: &mut *game,
                        lp: &mut *lp,
                    });
                    ((), commit)
                });
            },
            atlas,
        );
    }
}
use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
