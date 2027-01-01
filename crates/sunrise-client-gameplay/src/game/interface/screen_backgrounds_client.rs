use super::*;
use crate::game::client_side::screens::ScreenClientExt as _;
use crate::game::host::draw::GameDrawContext;
#[path = "screen_backgrounds/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;

impl crate::game::ClientGame<'_> {
    /// `LevelExtractor` / `LevelRenderer`: the world border wall this frame.
    pub(in crate::game) fn border_draw(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        camera: [f64; 3],
        partial: f32,
    ) -> Option<sunrise_client::gfx::BorderDraw> {
        use sunrise_client::border_render::{self, BorderRenderer};
        let distance = f64::from(self.effective_render_distance() * 16);
        border_render::extract(
            &lp.common.lv.border,
            partial,
            camera,
            distance,
            &mut self.client.border_state,
        );
        // `LevelRenderer.repositionCamera`: the wall is rebuilt when the camera
        // enters another `SectionPos` (it only holds the stretch in range).
        let section = camera.map(|c| (c.floor() as i32) >> 4);
        if self.client.border_section != Some(section) {
            self.client.border_renderer.invalidate();
            self.client.border_section = Some(section);
        }
        // Camera.depthFar, as the renderer's far plane.
        let depth_far = sunrise_client::camera::depth_far(
            self.effective_render_distance(),
            self.client.settings.cloud_range,
        );
        if !self.client.border_renderer.prepare(
            &self.client.border_state,
            camera,
            distance,
            depth_far,
        ) {
            return None;
        }
        let millis = self.visual_millis(lp);
        Some(sunrise_client::gfx::BorderDraw {
            vertices: self.client.border_renderer.vertices,
            rebuilt: self.client.border_renderer.take_rebuilt(),
            transforms: self.client.border_renderer.transforms(
                &self.client.border_state,
                camera,
                millis,
            ),
            sides: BorderRenderer::sides(&self.client.border_state, camera, distance),
        })
    }
    /// Draw the presentation retained by the existing load tracker, if one matched at entry.
    pub fn draw_dimension_transition_screen(
        &self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        tracker: &sunrise_client::level_loading::LevelLoadTracker,
        progress: Option<f32>,
    ) -> bool {
        let Some(screen) = tracker.transition_screen() else {
            return false;
        };
        let paint = batch.paint_checkpoint();
        let sounds = self.client.mod_sounds.pending_checkpoint();
        let blur_requested = self.client.screen_blur_requested.get();
        let clear_particles = self.client.mod_clear_particles.get();
        let camera_type = self.client.requested_camera_type.get();
        if screen.draw(
            &crate::game::client_side::ClientAtRef { g: self, lp: &*lp },
            tracker.reason.into(),
            progress,
            &mut GameDrawContext::new(lp, self, batch),
        ) {
            return true;
        }
        paint.discard(batch);
        self.client.mod_sounds.discard_pending_since(sounds);
        self.client.screen_blur_requested.set(blur_requested);
        self.client.mod_clear_particles.set(clear_particles);
        self.client.requested_camera_type.set(camera_type);
        false
    }
    /// `LevelLoadingScreen.extractBackground`.
    pub fn draw_level_loading_background(
        &self,
        batch: &mut HudBatch,
        reason: sunrise_client::level_loading::Reason,
    ) {
        use sunrise_client::level_loading::Reason;
        let atlas = &self.client.gui.atlas;
        let (w, h) = (batch.width, batch.height);
        match reason {
            // The panorama and its blur are drawn by the renderer.
            Reason::Other => sunrise_client::ui::menu_background_full(batch, atlas, w, h, false),
            Reason::NetherPortal => {
                let (width, height) = if batch.content_clip().is_some() {
                    let [_, _, width, height] = batch.target_rect();
                    (width.ceil() as i32, height.ceil() as i32)
                } else {
                    (w as i32, h as i32)
                };
                let start = batch.vertices.len();
                let overlay = hud_overlays::portal_overlay(width, height, 1.0);
                hud_layout::paint(batch, atlas, &[overlay]);
                batch.shift_to_target_since(start, [0.0; 2]);
            }
            Reason::EndPortal => batch.fill_target(atlas, rgba(20, 20, 20, 255)),
        }
    }
    /// Dispatch at the boundary reported by the screen that owns the drawing.
    /// No view or layout is built unless this particular phase has a listener.
    /// A mod's own screen: all of it is what the mods draw in its phases.
    pub(in crate::game) fn draw_mod_screen(
        &self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
    ) {
        use sunrise_client::screen_draw::RenderPhase;
        self.draw_screen_phase(lp, batch, RenderPhase::Background);
        self.draw_screen_phase(lp, batch, RenderPhase::Foreground);
    }
    /// Draw mounted widgets belonging to the topmost active overlay screen
    /// (`overlay_id`) inside that overlay's own draw pass, before tooltips.
    pub(in crate::game) fn draw_overlay_mounted_widgets(
        &self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        overlay_id: &'static str,
    ) {
        if sunrise_client::widgets::is_collecting_widgets() {
            return;
        }
        if self.observed_overlay_now() == Some(overlay_id) {
            self.draw_mounted_screen_widgets(lp, batch);
            self.draw_pending_widget_tooltip(lp, batch);
        }
    }
    #[sunrise_mod_api_macros::replaceable]
    pub fn draw_screen_phase(
        &self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        phase: sunrise_client::screen_draw::RenderPhase,
    ) {
        if sunrise_client::widgets::is_collecting_widgets() {
            return;
        }
        use sunrise_client::screen_draw::RenderPhase;
        if matches!(phase, RenderPhase::Foreground) {
            if !self.screen_over_playing() {
                self.draw_mounted_screen_widgets(lp, batch);
            }
            self.draw_container_hooks(lp, batch);
        }
        let hook = match phase {
            RenderPhase::Background => mod_api::HookId::ScreenRenderBackground,
            RenderPhase::Foreground => mod_api::HookId::ScreenRenderForeground,
        };
        if !mod_api::__private::listened(hook) {
            return;
        }
        let view = self
            .screen_render_view(lp, batch)
            .or_else(|| self.title_screen_render_view(lp, batch));
        if let Some(view) = view {
            match phase {
                RenderPhase::Background => self.native_screen_render_background(lp, batch, &view),
                RenderPhase::Foreground => self.native_screen_render_foreground(lp, batch, &view),
            }
        }
    }
    /// `ScreenEvent.Render.Post`, after the screen's drawing and tooltips,
    /// including when Pre cancelled. Gameplay overlays keep their exclusions.
    /// Its view's `regions` is what this draw published
    /// (`publish_screen_regions`): empty when Pre cancelled the drawing.
    /// This is a notice; mounted children draw
    /// inside the Pre-guarded contents pass (`draw_screen_phase`).
    pub(in crate::game) fn draw_screen_with_post_hook(
        &self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
    ) {
        if sunrise_client::widgets::is_collecting_widgets() {
            return;
        }
        self.draw_pending_widget_tooltip(lp, batch);
        if let Some(view) = self.screen_render_view(lp, batch) {
            self.screen_render_end(lp, batch, &view);
        }
    }
    /// `ScreenEvent.Render.Post` for the topmost overlay screen drawn over gameplay
    /// (`sign_editor`, `book_view`, `book_edit`, `dialog`, `server_pack_prompt`,
    /// `code_of_conduct`, `link_prompt`, `command_prompt`), once a frame after the
    /// overlay has drawn and before context menus and toasts.
    pub(in crate::game) fn draw_overlay_screen_with_post_hook(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
    ) {
        if sunrise_client::widgets::is_collecting_widgets() {
            return;
        }
        if let Some(view) = self.overlay_screen_render_view(lp, batch) {
            self.screen_render_end(lp, batch, &view);
        }
    }
    /// The topmost overlay screen as `ScreenEvent.Render.Post` sees it, once a frame:
    /// None when no overlay is active, when no mod listens to `screen_render_post`, or
    /// when a book or sign overlay did not draw (outside a world or behind `Screen::Win`).
    pub(in crate::game::client_side) fn overlay_screen_render_view(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &HudBatch,
    ) -> Option<mod_api::ScreenView<'_>> {
        let id = self.observed_overlay_now()?;
        if !mod_api::__private::listened(mod_api::HookId::ScreenRenderPost) {
            return None;
        }
        if !self.prompt_open()
            && (lp.common.pl.player.is_none()
                || self.client.title.0.is_some()
                || self.remote_loading(lp)
                || self.client.screen == Screen::Win)
        {
            return None;
        }
        Some(self.screen_overlay_view_in(batch, id))
    }
    /// `ScreenEvent.Render.Pre` for the open screen: whether it draws.
    /// Background and Foreground are reported by the screen while drawing.
    pub(in crate::game) fn draw_screen_with_pre_hook(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
    ) -> bool {
        if sunrise_client::widgets::is_collecting_widgets() {
            return true;
        }
        let drawn = match self.screen_render_view(lp, batch) {
            Some(view) => self.screen_render_begin(lp, batch, &view),
            None => true,
        };
        if !drawn {
            sunrise_client::widgets::mark_render_vetoed();
        }
        drawn
    }
    /// `draw_screen_with_post_hook` for the title's own screen, once a frame,
    /// after it has drawn and before the toasts.
    pub(in crate::game) fn draw_title_screen_with_post_hook(
        &self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
    ) {
        if sunrise_client::widgets::is_collecting_widgets() {
            return;
        }
        self.draw_pending_widget_tooltip(lp, batch);
        if let Some(view) = self.title_screen_render_view(lp, batch) {
            self.screen_render_end(lp, batch, &view);
        }
    }
    /// `draw_screen_with_pre_hook` for the title's own screens.
    pub(in crate::game) fn draw_title_screen_with_pre_hook(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
    ) -> bool {
        if sunrise_client::widgets::is_collecting_widgets() {
            return true;
        }
        let drawn = match self.title_screen_render_view(lp, batch) {
            Some(view) => self.screen_render_begin(lp, batch, &view),
            None => true,
        };
        if !drawn {
            sunrise_client::widgets::mark_render_vetoed();
        }
        drawn
    }
    /// `Screen.extractBlurredBackground` over the panorama or the world and
    /// HUD, when `menuBackgroundBlurriness` is at least 1.
    pub fn menu_blur(&self, lp: &crate::game::ClientTurn) -> Option<f32> {
        let blurred = self.remote_loading(lp)
            || self.client.title.0.as_ref().is_some_and(|t| {
                matches!(self.client.screen, Screen::Options | Screen::Win)
                    || !matches!(t.mode, sunrise_client::title::Mode::Main)
            })
            || (self.client.title.0.is_none()
                && lp.common.pl.player.is_some()
                && (self.client.screen.blurs_background(self.client.pause_menu)
                    || self.dialog_open()
                    || (self.client.screen == Screen::Win && self.win_screen_pauses())))
            || self.client.screen_blur_requested.get();
        let radius = self.client.settings.menu_blur as f32;
        let mut radius = (blurred && radius >= 1.0).then_some(radius);
        self.native_menu_background(lp, &mut radius);
        radius.filter(|r| r.is_finite() && (1.0..=64.0).contains(r))
    }
    /// `Screen.renderTransparentBackground`: draws the translucent dark background
    /// behind an in-game screen (inventory, containers, creative, books, signs, editors),
    /// giving native mods a chance to suppress it (`Flow::Cancel`) or apply menu blur / tiled background.
    #[sunrise_mod_api_macros::replaceable]
    pub(in crate::game) fn render_transparent_background(
        &self,
        lp: &crate::game::ClientTurn,
        screen: &str,
        batch: &mut HudBatch,
    ) {
        if sunrise_client::widgets::is_collecting_widgets() {
            return;
        }
        let mut canceled = false;
        self.native_screen_transparent_background(lp, screen, batch, &mut canceled);
        if !canceled {
            let atlas = &self.client.gui.atlas;
            batch.fill_target(atlas, rgba(16, 16, 16, 160));
        }
        // Screen.extractBackground draws deferred subtitles after its dimming and before widgets.
        self.draw_deferred_subtitles(batch);
    }
    pub fn requested_post_effects(&self, lp: &crate::game::ClientTurn) -> Vec<String> {
        let mut out = Vec::new();
        self.sync_requested_post_effects(lp, &mut out, std::iter::empty());
        out
    }
    /// The open screen as the render hooks see it, once a frame: not while
    /// playing with no screen, nor while an overlay screen (`screen_over_playing`)
    /// covers the open screen, and None with no mod listening to a render hook,
    /// so nothing is built then.
    pub(in crate::game::client_side) fn screen_render_view(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &HudBatch,
    ) -> Option<mod_api::ScreenView<'_>> {
        let screen = self.client.screen;
        if screen == Screen::Playing || self.screen_over_playing() || !self.screen_render_listened()
        {
            return None;
        }
        // slot_count mirrors slots() without allocating; keep them in step.
        debug_assert_eq!(self.slot_count(lp), self.slots(lp).len());
        Some(self.screen_view(lp, batch, screen))
    }
    /// The frame shows the title's panorama, not a level: the title screen, or a
    /// LevelLoadingScreen (Reason.OTHER), which draws it too.
    pub fn shows_panorama(&self, lp: &crate::game::ClientTurn) -> bool {
        self.client.title.0.is_some() || self.remote_loading(lp)
    }
    /// `GameRenderer.update`'s `requestedPostEffects`: `end_of_frame` (a resource
    /// pack's own chain), then the server's `LocalPlayer.postEffects`, then the
    /// active spectated entity's chain, then `extra`. Reuses unchanged `String`
    /// slots in `out` without deduplicating repeated effect IDs.
    pub fn sync_requested_post_effects<'a>(
        &self,
        lp: &crate::game::ClientTurn,
        out: &mut Vec<String>,
        extra: impl IntoIterator<Item = &'a str>,
    ) {
        fn set_slot(out: &mut Vec<String>, len: &mut usize, id: &str) {
            if let Some(slot) = out.get_mut(*len) {
                if slot != id {
                    slot.clear();
                    slot.push_str(id);
                }
            } else {
                out.push(id.to_owned());
            }
            *len += 1;
        }
        let mut len = 0;
        if self.client.title.0.is_none() && lp.common.pl.player.is_some() {
            set_slot(out, &mut len, "minecraft:end_of_frame");
            for effect in &self.client.post_effects {
                set_slot(out, &mut len, effect);
            }
            if self.client.spectated_post_effect_active
                && let Some(effect) = self.client.spectated_post_effect
            {
                set_slot(out, &mut len, effect);
            }
        }
        for effect in extra {
            set_slot(out, &mut len, effect);
        }
        out.truncate(len);
    }
    /// The title's own screen as the render hooks see it, once a frame: not
    /// when a screen of the game's own is over the title (Options draws and
    /// fires its own), nor while a dialog, a prompt or a connect or load
    /// hides it, and None with no mod listening to a render hook.
    pub fn title_screen_render_view(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &HudBatch,
    ) -> Option<mod_api::ScreenView<'_>> {
        if self.client.screen != Screen::Playing
            || self.screen_over_playing()
            || self.remote_loading(lp)
            || !self.screen_render_listened()
        {
            return None;
        }
        self.title_screen_view(batch)
    }
}
