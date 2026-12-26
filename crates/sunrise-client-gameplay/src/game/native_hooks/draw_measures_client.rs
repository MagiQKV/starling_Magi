use super::*;

/// Helpers for native mods, kept as stable as the hook points.
// Native mods use these; nothing in Sunrise does.
impl crate::game::ClientGame<'_> {
    /// The width of `text` in GUI pixels, as `native_text` draws it on `draw` (`Font.width`).
    #[sunrise_mod_api_macros::replaceable]
    pub(in crate::game) fn native_text_width(&self, _draw: &HudBatch, text: &str) -> f32 {
        HudBatch::text_width(&self.client.gui.atlas, text)
    }
    /// The width of styled `text` in GUI pixels (`Font.width(Component)`).
    pub(in crate::game) fn native_text_width_styled(&self, text: &Text) -> f32 {
        self.client
            .gui
            .atlas
            .font
            .width_text_with_font(text, "minecraft:default")
    }
    /// The size of a GUI atlas sprite in its own pixels, if present.
    pub fn gui_sprite_pixels(&self, name: &str) -> Option<[f32; 2]> {
        let r = self.client.gui.atlas.gui_rect(name)?;
        Some([r.w as f32, r.h as f32])
    }
}
