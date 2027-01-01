//! Client draw operations through the existing GUI drawing context.

use crate::game::ClientGame;
use sunrise_client::hud::{HudBatch, rgba};
use sunrise_game_data::text::Text;
use sunrise_items::items::ItemStack as EngineStack;

impl ClientGame<'_> {
    /// `GuiGraphics.fillGradient` for [`mod_api::DrawContext::fill_gradient`]: `rect` is
    /// `[x, y, w, h]` and `top` / `bottom` are ARGB at `y` / `y + h`. Zero area,
    /// one-axis inversion or non-finite input draws nothing; both axes inverted flips the colours.
    pub(in crate::game) fn native_fill_gradient(
        &self,
        batch: &mut HudBatch,
        rect: [f32; 4],
        top: u32,
        bottom: u32,
    ) {
        if rect.into_iter().all(f32::is_finite) {
            sunrise_client::hud_layout::paint_fill_gradient(
                batch,
                &self.client.gui.atlas,
                rect,
                top,
                bottom,
            );
        }
    }
    /// Vanilla's nine-slice widget rendering. `color` is ARGB, as `fill` uses.
    pub(in crate::game) fn native_gui_nine_slice(
        &self,
        batch: &mut HudBatch,
        sprite: &str,
        rect: [f32; 4],
        color: u32,
    ) {
        let color = text_color(color);
        sunrise_client::ui::nine_slice(
            batch,
            &self.client.gui.atlas,
            sprite,
            rect[0],
            rect[1],
            rect[2],
            rect[3],
            color,
        );
    }
    /// Draw the whole sprite `name` stretched into `rect`, tinted by ARGB `tint`.
    /// `GuiGraphics.blitSprite`: the whole sprite at `rect` as its `gui.scaling` says (nine-sliced,
    /// tiled, or stretched), tinted by `tint`; false when the sprite is unknown or the rectangle
    /// has no area.
    pub(in crate::game) fn native_sprite_whole(
        &self,
        batch: &mut HudBatch,
        name: &str,
        rect: [f32; 4],
        tint: Option<u32>,
    ) -> bool {
        if !rect.iter().all(|v| v.is_finite()) || rect[2] <= 0.0 || rect[3] <= 0.0 {
            return false;
        }
        let Some(_) = self.client.gui.atlas.gui_draw_rect(name) else {
            return false;
        };
        let color = text_color(tint.unwrap_or(u32::MAX));
        let start = batch.vertices.len();
        sunrise_client::ui::nine_slice(
            batch,
            &self.client.gui.atlas,
            name,
            rect[0],
            rect[1],
            rect[2],
            rect[3],
            color,
        );
        batch.bind_gui_atlas(start, &self.client.gui.atlas, name);
        true
    }
    /// A raw stretched sub-region of a GUI sprite (`Texture` drawing): `src` in sprite pixels into
    /// `dst` in GUI pixels, ignoring `gui.scaling`.
    pub(in crate::game) fn native_sprite_region(
        &self,
        batch: &mut HudBatch,
        name: &str,
        src: [f32; 4],
        dst: [f32; 4],
        tint: Option<u32>,
    ) -> bool {
        if !src.iter().all(|v| v.is_finite()) || src[2] <= 0.0 || src[3] <= 0.0 {
            return false;
        }
        if !dst.iter().all(|v| v.is_finite()) || dst[2] <= 0.0 || dst[3] <= 0.0 {
            return false;
        }
        self.native_sprite(batch, name, src, dst, tint)
    }
    /// A vanilla tooltip at the cursor, in GUI pixels.
    pub(in crate::game) fn native_gui_tooltip(
        &self,
        batch: &mut HudBatch,
        lines: &[Text],
        at: [f32; 2],
    ) {
        sunrise_client::ui::tooltip(batch, &self.client.gui.atlas, lines, (at[0], at[1]));
    }
    /// A label centred in `rect`, sliding back and forth on the GUI clock when too wide
    /// (`GuiGraphics.drawScrollingString`).
    pub(in crate::game) fn native_scrolling_text(
        &self,
        batch: &mut HudBatch,
        text: &Text,
        rect: [f32; 4],
        argb: u32,
    ) {
        let [x, y, w, h] = rect;
        if !rect.iter().all(|v| v.is_finite()) || w <= 0.0 || h <= 0.0 {
            return;
        }
        // `DrawContext::scrolling_text` takes ARGB; text painters take `rgba`'s ABGR.
        let color = text_color(argb);
        sunrise_client::ui::scrolling_text(
            batch,
            &self.client.gui.atlas,
            text,
            x,
            x + w,
            y,
            y + h,
            color,
        );
    }
    /// `IFontExtension.ellipsize`: `text` when it fits `width` GUI pixels, otherwise its longest
    /// start followed by `"..."`. When even the ellipsis does not fit, the text is trimmed without
    /// one, so the result is never wider than `width` (except for a single wide character).
    pub(in crate::game) fn native_ellipsize(&self, text: &Text, width: f32) -> Text {
        if !width.is_finite() || width < 0.0 {
            return Text::empty();
        }
        // `ComponentRenderUtils.clipText` takes whole GUI pixels.
        let width = width.floor() as i32;
        if width <= 0 {
            return Text::empty();
        }
        let measure = sunrise_client::screen_draw::Measure(&self.client.gui.atlas.font);
        sunrise_client::screen_draw::ellipsize(&measure, text, width)
    }
    /// `GuiGraphicsExtractor.textWithWordWrap`'s layout: the lines `text` wraps to at `width`.
    pub(in crate::game) fn native_wrap_text(&self, text: &Text, width: f32) -> Vec<Text> {
        if !width.is_finite() || width <= 0.0 {
            return Vec::new();
        }
        // `ComponentRenderUtils.wrapComponents` takes whole GUI pixels.
        let width = width.floor() as i32;
        if width <= 0 {
            return Vec::new();
        }
        let measure = sunrise_client::screen_draw::Measure(&self.client.gui.atlas.font);
        measure.split(text, width)
    }
    /// Draw sprite `name` at its largest aspect-correct size inside `rect`, centred.
    pub(in crate::game) fn native_sprite_inscribed(
        &self,
        batch: &mut HudBatch,
        name: &str,
        rect: [f32; 4],
    ) -> bool {
        let [x, y, w, h] = rect;
        if !rect.iter().all(|v| v.is_finite()) || w <= 0.0 || h <= 0.0 {
            return false;
        }
        let Some([sw, sh]) = self.gui_sprite_pixels(name) else {
            return false;
        };
        if sw <= 0.0 || sh <= 0.0 {
            return false;
        }
        let scale = (w / sw).min(h / sh);
        let (dw, dh) = (sw * scale, sh * scale);
        let dst = [x + (w - dw) / 2.0, y + (h - dh) / 2.0, dw, dh];
        self.native_sprite(batch, name, [0.0, 0.0, sw, sh], dst, None)
    }

    /// Draw an item stack with custom count/decoration text (or None) at `at` in GUI units.
    pub(in crate::game) fn native_gui_draw_item_with(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
        stack: &EngineStack,
        at: [f32; 2],
        text: Option<&str>,
    ) {
        self.draw_item_model(lp, batch, stack, at[0], at[1], 0);
        self.draw_item_decorations(lp, batch, stack, at[0], at[1], text);
    }
    /// Whether a specific key is currently held down.
    /// `key` is the vanilla physical key or mouse button name (`key.keyboard.left.shift`,
    /// `key.mouse.left`, for example). Unknown names are not down. Modifier combinations use
    /// `ClientHost::modifiers`.
    pub fn is_key_down(&self, key: &str) -> bool {
        match sunrise_client::keybinds::key_code(key) {
            Some(key) => self.client.physical_keys.contains(&key),
            None => sunrise_client::keybinds::mouse_button(key)
                .is_some_and(|button| self.client.physical_buttons.contains(&button)),
        }
    }
}

/// Convert a `DrawContext` ARGB colour to the ABGR the HUD painters expect.
fn text_color(argb: u32) -> u32 {
    let [a, r, g, b] = argb.to_be_bytes();
    rgba(r, g, b, a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argb_colours_reach_hud_painters_as_abgr() {
        // A DrawContext colour is 0xAARRGGBB; the HUD batch packs 0xAABBGGRR.
        assert_eq!(text_color(0xFF33_66CC), 0xFFCC_6633);
        assert_eq!(text_color(0x8012_3456), 0x8056_3412);
    }

    #[test]
    #[ignore = "daily"]
    fn tooltip_helpers_read_live_keys_and_draw_count_overrides() {
        super::super::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                use winit::keyboard::KeyCode;

                game.client.physical_keys.insert(KeyCode::ShiftLeft);
                assert!(game.is_key_down("key.keyboard.left.shift"));
                assert!(!game.is_key_down("key.keyboard.right.shift"));
                assert!(!game.is_key_down("not-a-key"));
                game.client.physical_keys.clear();
                assert!(!game.is_key_down("key.keyboard.left.shift"));

                let stack = EngineStack::new("minecraft:diamond", 5);
                let mut automatic = HudBatch::scratch([320, 240]);
                game.native_gui_draw_item_with(lp, &mut automatic, &stack, [16.0, 32.0], None);
                let mut custom = HudBatch::scratch([320, 240]);
                game.native_gui_draw_item_with(lp, &mut custom, &stack, [16.0, 32.0], Some("7"));
                assert!(!automatic.vertices.is_empty());
                assert_ne!(
                    bytemuck::cast_slice::<_, u8>(&automatic.vertices),
                    bytemuck::cast_slice::<_, u8>(&custom.vertices),
                    "custom count text must reach the actual GUI geometry"
                );
            });
        });
    }
    #[test]
    fn a_nonwhite_argb_label_keeps_its_colour() {
        // Opaque red: ARGB 0xFFFF0000 is ABGR 0xFF0000FF to a text painter.
        assert_eq!(super::text_color(0xFFFF_0000), 0xFF00_00FF);
        // Opaque teal-ish: ARGB 0xFF112233 keeps R and B swapped.
        assert_eq!(super::text_color(0xFF11_2233), 0xFF33_2211);
        assert_eq!(super::text_color(0xFFFF_FFFF), 0xFFFF_FFFF);
    }
}
