/// The hook points. Each does nothing in Sunrise.
#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// `Screen.renderTransparentBackground`: draws the translucent dark background
    /// behind an in-game screen (inventory, container, creative, book, sign, editor).
    /// Set `canceled` (or return `Flow::Cancel`) to suppress the vanilla dark gradient,
    /// allowing a mod to draw its own background or apply menu background blur
    /// via `Host::apply_screen_blur`. API @API:screen_transparent_background@.
    pub(in crate::game) fn native_screen_transparent_background(
        &self,
        lp: &crate::game::ClientTurn,
        screen: &str,
        batch: &mut HudBatch,
        canceled: &mut bool,
    ) {
        self.fire_screen_transparent_background(lp, screen, batch, canceled);
    }
}

/// Helpers for native mods, kept as stable as the hook points.
// Native mods use these; nothing in Sunrise does.
#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// The user's configured menu background blur radius (`menuBackgroundBlurriness` in options.txt,
    /// usually 0.0 to 10.0; default 5.0). 0.0 means blur is turned off. API @API:screen_transparent_background@.
    pub(in crate::game) fn menu_blur_radius(&self) -> f32 {
        self.client.settings.menu_blur as f32
    }
    /// `Screen.renderMenuBackground`: draws the tiled menu background (32x32) across `rect`
    /// (`[x, y, w, h]` in GUI pixels). If `in_world` is true, uses the dark translucent
    /// texture (`gui/inworld_menu_background`); otherwise uses the opaque dirt-like
    /// texture (`gui/menu_background`). API @API:screen_transparent_background@.
    pub(in crate::game) fn native_draw_menu_background(
        &self,
        batch: &mut HudBatch,
        rect: [f32; 4],
        in_world: bool,
    ) {
        let [x, y, w, h] = rect;
        sunrise_client::ui::menu_background(batch, &self.client.gui.atlas, x, y, w, h, in_world);
    }
    /// [`native_draw_menu_background`](Self::native_draw_menu_background) plus vanilla's list
    /// background and its header and footer separators when `piping`
    /// (`BackgroundWithPipingWidget`). The separators sit immediately above and below `rect`,
    /// and every strip is drawn at the panel's own width rather than the screen's.
    pub(in crate::game) fn native_draw_menu_background_with_piping(
        &self,
        batch: &mut HudBatch,
        rect: [f32; 4],
        in_world: bool,
        piping: bool,
    ) {
        if !piping {
            self.native_draw_menu_background(batch, rect, in_world);
            return;
        }
        if !rect.iter().all(|v| v.is_finite()) || rect[2] <= 0.0 || rect[3] <= 0.0 {
            return;
        }
        let atlas = &self.client.gui.atlas;
        let list = if in_world {
            "gui/inworld_menu_list_background"
        } else {
            "gui/menu_list_background"
        };
        let Some([list_rect, header_rect, footer_rect]) = piping_rects(rect) else {
            return;
        };
        self.native_draw_menu_background(batch, rect, in_world);
        sunrise_client::ui::tiled(
            batch,
            atlas,
            list,
            list_rect[0],
            list_rect[1],
            list_rect[2],
            list_rect[3],
            32.0,
            u32::MAX,
        );
        let (header, footer) = if in_world {
            (
                "gui/inworld_header_separator",
                "gui/inworld_footer_separator",
            )
        } else {
            ("gui/header_separator", "gui/footer_separator")
        };
        // `BackgroundWithPipingWidget.renderWidget`: the header at `top - 2`, the footer at
        // `bottom`, both 2 pixels tall and as wide as the panel.
        sunrise_client::ui::tiled_sized(
            batch,
            atlas,
            header,
            header_rect[0],
            header_rect[1],
            header_rect[2],
            header_rect[3],
            [32.0, 2.0],
            u32::MAX,
        );
        sunrise_client::ui::tiled_sized(
            batch,
            atlas,
            footer,
            footer_rect[0],
            footer_rect[1],
            footer_rect[2],
            footer_rect[3],
            [32.0, 2.0],
            u32::MAX,
        );
    }
    /// Repeats sprite `sprite` across `rect` (`[x, y, w, h]` in GUI pixels) with each tile
    /// sized `size` GUI pixels square, tinted by `argb`. False when the sprite is not in the HUD atlas.
    /// API @API:screen_transparent_background@.
    pub(in crate::game) fn native_tiled_sprite(
        &self,
        batch: &mut HudBatch,
        sprite: &str,
        rect: [f32; 4],
        size: f32,
        argb: u32,
    ) -> bool {
        let atlas = &self.client.gui.atlas;
        if atlas.gui_rect(sprite).is_none() {
            return false;
        }
        let [x, y, w, h] = rect;
        let [a, r, g, b] = argb.to_be_bytes();
        sunrise_client::ui::tiled(batch, atlas, sprite, x, y, w, h, size, rgba(r, g, b, a));
        true
    }
}

/// The panel, its header strip immediately above it and its footer strip immediately below it,
/// all as wide as the panel (`BackgroundWithPipingWidget`).
fn piping_rects([x, y, w, h]: [f32; 4]) -> Option<[[f32; 4]; 3]> {
    if !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite()) || w <= 0.0 || h <= 0.0 {
        return None;
    }
    Some([[x, y, w, h], [x, y - 2.0, w, 2.0], [x, y + h, w, 2.0]])
}
