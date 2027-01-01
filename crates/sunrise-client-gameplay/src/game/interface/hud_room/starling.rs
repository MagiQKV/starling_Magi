//! Starling's part of hud_room.rs, out of Sunrise's file (tools/starling/move_out.py): what Starling
//! adds there lives here, so a sync with Sunrise meets only the `mod` line.
#![allow(clippy::wildcard_imports)]

#[allow(unused_imports)]
use super::*;
use sunrise_client::hud::HudBatch;
#[cfg(target_os = "android")]
use sunrise_gameplay_common::game::Screen;

/// The HUD works in local safe-area coordinates. Move its vertices and item
/// scissors back into the full frame after drawing it.
pub(in crate::game) struct HudArea {
    pub(super) full: [f32; 2],
    pub(super) origin: [f32; 2],
    pub(super) first_vertex: usize,
    pub(super) first_blend: usize,
}

impl HudArea {
    pub(in crate::game) fn begin(
        batch: &mut HudBatch,
        [left, top, right, bottom]: [f32; 4],
    ) -> Self {
        let area = Self {
            full: [batch.width, batch.height],
            origin: [left, top],
            first_vertex: batch.vertices.len(),
            first_blend: batch.blends.len(),
        };
        batch.width -= left + right;
        batch.height -= top + bottom;
        area
    }

    pub(in crate::game) fn finish(self, batch: &mut HudBatch) {
        let [x, y] = self.origin;
        [batch.width, batch.height] = self.full;
        if self.origin == [0.0; 2] {
            return;
        }
        for vertex in &mut batch.vertices[self.first_vertex..] {
            vertex.pos[0] += x;
            vertex.pos[1] += y;
        }
        for (_, blend) in &mut batch.blends[self.first_blend..] {
            use sunrise_client::hud::Blend;
            if let Blend::Depth(rect) | Blend::DepthGlint(rect) = blend {
                rect[0] += (x * batch.scale) as u32;
                rect[1] += (y * batch.scale) as u32;
            }
        }
    }

    #[cfg(target_os = "android")]
    pub(in crate::game) fn local_point(&self, point: [f32; 2], scale: f32) -> [f32; 2] {
        std::array::from_fn(|axis| point[axis] / scale - self.origin[axis])
    }
}

impl crate::game::ClientGame<'_> {
    pub(in crate::game) fn interface_point(&self, p: [f32; 2], scale: f32) -> (f32, f32) {
        let [x, y] = self.interface_origin();
        (p[0] / scale - x, p[1] / scale - y)
    }

    pub(in crate::game) fn interface_window_point(
        &self,
        point: (f32, f32),
        scale: f32,
    ) -> winit::dpi::PhysicalPosition<f64> {
        let [x, y] = self.interface_origin();
        winit::dpi::PhysicalPosition::new(
            f64::from((point.0 + x) * scale),
            f64::from((point.1 + y) * scale),
        )
    }

    /// Where the menus' safe area starts in the window (`sync_interface_cursor`): the pointer is
    /// in its coordinates while a menu shows.
    pub(in crate::game) fn interface_origin(&self) -> [f32; 2] {
        #[cfg(target_os = "android")]
        {
            self.client.chat_ui.interface_origin
        }
        #[cfg(not(target_os = "android"))]
        {
            [0.0; 2]
        }
    }
    /// Menus use the framebuffer's GUI scale and lay out within its safe area.
    pub(in crate::game) fn interface_batch(&self, size: [u32; 2]) -> HudBatch {
        HudBatch::for_frame(&self.gui_frame_for(size))
    }

    /// `frame` without what the menus keep clear of on a phone (`gui_frame_for`).
    pub(in crate::game) fn interface_frame(
        &self,
        frame: sunrise_client::window::GuiFrame,
    ) -> sunrise_client::window::GuiFrame {
        #[cfg(target_os = "android")]
        let frame = {
            let mut frame = frame;
            let [left, top, right, bottom] = self.interface_insets(&HudBatch::for_frame(&frame));
            let [width, height] = frame.gui.size;
            frame.gui.size = [
                width.saturating_sub((left + right) as u32),
                height.saturating_sub((top + bottom) as u32),
            ];
            frame
        };
        frame
    }
    pub(in crate::game) fn interface_area(&self, batch: &mut HudBatch) -> HudArea {
        let insets = self.interface_insets(batch);
        HudArea::begin(batch, insets)
    }

    pub(in crate::game) fn draw_interface_overlays(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
    ) {
        let area = self.interface_area(batch);
        self.draw_slot_touch(lp, batch);
        // The confirmation screen takes the dialog's place.
        if self.client.command_prompt.0.is_none() {
            self.draw_dialog(lp, batch);
        }
        self.draw_pack_prompt(lp, batch);
        self.draw_code_of_conduct(lp, batch);
        self.draw_link_prompt(lp, batch);
        area.finish(batch);

        self.draw_touch(lp, batch);

        let area = self.interface_area(batch);
        self.draw_chat_bar(batch);
        self.draw_command_prompt(lp, batch);
        area.finish(batch);
    }

    /// `remote_loading`, with the body as the frame or event began (`sync_interface_cursor`): the
    /// menus' frame is asked for where no turn is at hand.
    #[cfg(target_os = "android")]
    fn menu_world_loading(&self) -> bool {
        use sunrise_client_render::level_loading::Reason;
        self.client.remote.as_ref().is_some_and(|r| {
            if r.level_load.is_active() {
                r.level_load.reason == Reason::Other
            } else {
                self.client.touch.without_body
            }
        })
    }

    pub(super) fn interface_insets(&self, batch: &HudBatch) -> [f32; 4] {
        #[cfg(target_os = "android")]
        if self.client.screen != Screen::Playing
            || self.client.title.0.is_some()
            || self.screen_over_playing()
            || self.menu_world_loading()
        {
            // Keep the editor in place while its sliders preview the menu bounds.
            let editing =
                self.client.screen == Screen::Options && self.client.chat_ui.options.display_open();
            return self.menu_margins(batch, editing);
        }
        let _ = batch;
        [0.0; 4]
    }

    #[cfg(target_os = "android")]
    pub(super) fn menu_margins(&self, batch: &HudBatch, editing: bool) -> [f32; 4] {
        use sunrise_client::android_display::{DisplayOption as D, interface_safe_zone};
        let margins = if editing {
            [0; 2]
        } else {
            [
                D::InterfaceHorizontal.value(&self.client.settings),
                D::InterfaceVertical.value(&self.client.settings),
            ]
        };
        interface_safe_zone([batch.width, batch.height], margins)
    }

    #[cfg(target_os = "android")]
    pub(in crate::game) fn button_safe_insets(&self, batch: &HudBatch) -> [f32; 4] {
        use sunrise_client::android_display::{DisplayOption as D, interface_safe_zone};
        interface_safe_zone(
            [batch.width, batch.height],
            [
                D::ButtonsHorizontal.value(&self.client.settings),
                D::ButtonsVertical.value(&self.client.settings),
            ],
        )
    }

    /// Rebase the pointer when the menu opens, closes, or changes size.
    pub(in crate::game) fn sync_interface_cursor(
        &mut self,
        lp: &crate::game::ClientTurn,
        size: [u32; 2],
    ) {
        self.client.touch.without_body = lp.common.pl.player.is_none();
        #[cfg(target_os = "android")]
        {
            let full = HudBatch::for_frame(&self.full_gui_frame_for(size));
            let [x, y, _, _] = self.interface_insets(&full);
            let [old_x, old_y] =
                std::mem::replace(&mut self.client.chat_ui.interface_origin, [x, y]);
            self.client.cursor.0 += old_x - x;
            self.client.cursor.1 += old_y - y;
        }
        #[cfg(not(target_os = "android"))]
        let _ = size;
    }

    /// Starling's Stats overlay, within the HUD's safe area. The frames' counter and graph are
    /// Sunrise's own layer now (sunrise-perf-overlay).
    pub(in crate::game) fn draw_performance_overlays(
        &mut self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
    ) {
        let area = HudArea::begin(batch, self.hud_safe_insets(batch));
        self.draw_stats_overlay(lp, batch);
        area.finish(batch);
    }

    pub(in crate::game) fn hud_safe_insets(&self, batch: &HudBatch) -> [f32; 4] {
        #[cfg(target_os = "android")]
        {
            use sunrise_client::android_display::{DisplayOption as D, safe_zone};
            safe_zone(
                [batch.width, batch.height],
                [
                    D::SafeHorizontal.value(&self.client.settings),
                    D::SafeVertical.value(&self.client.settings),
                ],
            )
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = batch;
            [0.0; 4]
        }
    }

    #[cfg(target_os = "android")]
    pub(super) fn draw_safe_zone(
        &self,
        batch: &mut HudBatch,
        zone: sunrise_client::android_display::SafeZone,
    ) {
        use sunrise_client::android_display::SafeZone;
        let (margins, color) = match zone {
            SafeZone::Hud => (self.hud_safe_insets(batch), 0xffffffff),
            SafeZone::Interface => (
                self.menu_margins(batch, false),
                sunrise_client::hud::rgba(188, 171, 255, 255),
            ),
            SafeZone::Buttons => (
                self.button_safe_insets(batch),
                sunrise_client::hud::rgba(115, 225, 193, 255),
            ),
        };
        let [left, top, right, bottom] = margins;
        let [right, bottom] = [batch.width - right - 2.0, batch.height - bottom - 2.0];
        for (x, y, dx, dy) in [
            (left, top, 1.0, 1.0),
            (right, top, -1.0, 1.0),
            (left, bottom, 1.0, -1.0),
            (right, bottom, -1.0, -1.0),
        ] {
            for [x, y, w, h] in [
                [x.min(x + 12.0 * dx), y, 14.0, 2.0],
                [x, y.min(y + 12.0 * dy), 2.0, 14.0],
            ] {
                batch.fill(&self.client.gui.atlas, x + 1.0, y + 1.0, w, h, 0xff162026);
                batch.fill(&self.client.gui.atlas, x, y, w, h, color);
            }
        }
    }

    pub(in crate::game) fn preview_display_safe_zone(&mut self, batch: &mut HudBatch) {
        #[cfg(target_os = "android")]
        if self.client.screen == Screen::Options {
            let [l, t, r, b] = self.interface_insets(batch);
            if let Some(zone) = self.client.chat_ui.options.safe_zone_preview(
                &self.client.settings,
                (batch.width - l - r, batch.height - t - b),
                self.client.cursor,
            ) {
                self.draw_safe_zone(batch, zone);
            }
        }
        let _ = batch;
    }
}
