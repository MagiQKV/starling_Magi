//! The sign editing screen (`SignEditScreen` / `HangingSignEditScreen`):
//! opened when a sign is placed, four lines limited to the sign's line
//! width, Up/Down/Enter move between lines, Escape or Done closes.
use crate::game::ClientGame;
use sunrise_client::{
    hud::{HudBatch, rgba},
    ui::EditBox,
};
use sunrise_core::position::BlockPos;
use sunrise_level::containers::BlockEntity;
use sunrise_level::signs_data::editor_sprite;
use sunrise_protocol::packets::play::{self, Serverbound as S};
use sunrise_sim::lan::{
    guest::{native_block_interaction_range, within_block_range},
    playerdata::ints_uuid,
};
use winit::keyboard::KeyCode;

pub struct SignEditor {
    pub pos: (i32, i32, i32),
    pub front: bool,
    pub line: usize,
    /// The line being edited (`AbstractSignEditScreen`'s text field).
    pub(in crate::game) edit: EditBox,
    /// `AbstractSignEditScreen.messages`: the side's lines as edited, sent
    /// when the editor closes, even if the sign is gone by then.
    pub(in crate::game) lines: [String; 4],
}

pub(in crate::game::client_side) fn sign_box() -> EditBox {
    let mut edit = EditBox::new(0.0, 0.0, 90.0, 9.0);
    edit.bordered = false;
    edit.max_length = play::SignLines::MAX_UTF16;
    edit.focused = true;
    edit
}

/// The Done button's text, `CommonComponents.GUI_DONE`, in the selected language.
pub(in crate::game::client_side) fn done_label() -> String {
    super::screen_info::tr("gui.done", &[])
}
/// AbstractSignEditScreen.init's Done button: `width / 2 - 100`,
/// `height / 4 + 144`, int GUI pixels.
pub(in crate::game::client_side) fn done_button(w: f32, h: f32) -> (f32, f32) {
    (
        (w.ceil() / 2.0).floor() - 100.0,
        (h.ceil() / 4.0).floor() + 144.0,
    )
}

impl ClientGame<'_> {
    /// `SignBlock.openTextEdit` for the front side after placement.
    pub fn open_sign_editor(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        pos: (i32, i32, i32),
        front: bool,
    ) {
        self.open_screen_overlay(lp, "sign_editor", |game, lp| {
            // Minecraft.setScreen: the editor already open is removed first.
            game.close_sign_editor(lp);
            let lines = match lp.common.lv.world.block_entities.get(&pos) {
                Some(BlockEntity::Sign(sign)) if front => sign.front.lines.clone(),
                Some(BlockEntity::Sign(sign)) => sign.back.lines.clone(),
                _ => Default::default(),
            };
            game.client.sign_edit = Some(SignEditor {
                pos,
                front,
                line: 0,
                edit: sign_box(),
                lines,
            });
            game.sign_load(lp);
            game.clear_device_keys();
            game.set_mapping_held("key.use", false);
            game.capture(lp, false);
        });
    }
    /// `AbstractSignEditScreen.tick`: the editor closes (and `removed` sends
    /// the text) once its sign is removed or the player's eyes are further
    /// than 4 blocks beyond the block interaction range
    /// (`SignBlockEntity.playerIsTooFarAwayToEdit`).
    pub(in crate::game::client_side) fn tick_sign_editor(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        let Some(edit) = &self.client.sign_edit else {
            return;
        };
        let (x, y, z) = edit.pos;
        let buffer = 4.0;
        let mut near = self.common.eye_position(&lp.common).is_some_and(|eye| {
            within_block_range(eye, self.common.reach(&lp.common) + buffer, [x, y, z])
        });
        if let Some(uuid) = self.common.level.player_uuid {
            native_block_interaction_range(
                &self.common.loop_context,
                ints_uuid(uuid),
                BlockPos::new(x, y, z),
                buffer,
                &mut near,
            );
        }
        let sign = matches!(
            lp.common.lv.world.block_entities.get(&edit.pos),
            Some(BlockEntity::Sign(_))
        );
        if !sign || !near {
            self.close_sign_editor(lp);
        }
    }
    pub fn close_sign_editor(&mut self, lp: &mut crate::game::ClientTurn) {
        if self.remove_sign_editor(lp) {
            self.refresh_screen_widgets(lp);
        }
        self.capture(lp, true);
    }

    /// `AbstractSignEditScreen.removed`: send what the client wrote, or
    /// keep it in the window's own world and send its guests the block update.
    pub fn remove_sign_editor(&mut self, lp: &mut crate::game::ClientTurn) -> bool {
        let Some(edit) = self.client.sign_edit.take() else {
            return false;
        };
        if self.client.remote.is_some() {
            self.send(
                lp,
                S::SignUpdate(play::SignUpdate {
                    pos: [edit.pos.0, edit.pos.1, edit.pos.2],
                    lines: edit.lines,
                    front: edit.front,
                }),
            );
        }
        // `SignBlockEntity.updateSignText`'s `setAllowedPlayerEditor(null)`:
        // the editor that closes gives the sign up.
        lp.common
            .lv
            .world
            .block_entities
            .set_sign_editor(edit.pos, None);
        true
    }
    /// `ClientPacketListener.handleOpenSignEditor`: the editor on a sign this
    /// client has.
    #[sunrise_mod_api_macros::replaceable]
    pub fn remote_open_sign_editor(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: play::OpenSignEditor,
    ) {
        let key = (p.pos[0], p.pos[1], p.pos[2]);
        if matches!(
            lp.common.lv.world.block_entities.get(&key),
            Some(BlockEntity::Sign(_))
        ) {
            self.open_sign_editor(lp, key, p.front);
        } else {
            log::warn!(
                "ignoring openTextEdit on a block that is no sign at {:?}",
                p.pos
            );
        }
    }
    pub(in crate::game::client_side) fn sign_edit_key(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: KeyCode,
        shortcut: Option<sunrise_client::clipboard::EditShortcut>,
    ) -> bool {
        if let Some(shortcut) = shortcut {
            self.sign_shortcut(lp, shortcut);
            true
        } else if matches!(
            key,
            KeyCode::Escape
                | KeyCode::Enter
                | KeyCode::NumpadEnter
                | KeyCode::ArrowUp
                | KeyCode::ArrowDown
                | KeyCode::ArrowLeft
                | KeyCode::ArrowRight
                | KeyCode::Home
                | KeyCode::End
                | KeyCode::Backspace
                | KeyCode::Delete
        ) {
            self.sign_input(lp, Some(key), None);
            true
        } else {
            false
        }
    }
    /// A key and the text it typed on the sign being edited (the keyboard,
    /// or a controller's on-screen keyboard).
    pub fn sign_input(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: Option<KeyCode>,
        typed: Option<&str>,
    ) {
        if self.client.sign_edit.is_none() {
            return;
        }
        match key {
            Some(KeyCode::Escape) => self.close_sign_editor(lp),
            Some(KeyCode::ArrowUp) => self.sign_move_line(lp, 3),
            Some(KeyCode::ArrowDown | KeyCode::Enter | KeyCode::NumpadEnter) => {
                self.sign_move_line(lp, 1)
            }
            Some(
                key @ (KeyCode::ArrowLeft
                | KeyCode::ArrowRight
                | KeyCode::Home
                | KeyCode::End
                | KeyCode::Backspace
                | KeyCode::Delete),
            ) => {
                let (ctrl, shift) = (self.has_control_down(), self.has_shift_down());
                self.sign_change(lp, |edit| {
                    edit.key(key, ctrl, shift);
                });
            }
            _ => {
                let Some(typed) = typed else {
                    return;
                };
                self.sign_change(lp, |edit| edit.insert_text(typed));
            }
        }
    }
    /// Up or down a line: the box writes the line it leaves and loads the next.
    pub(in crate::game::client_side) fn sign_move_line(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        by: usize,
    ) {
        self.sign_write(lp);
        if let Some(edit) = self.client.sign_edit.as_mut() {
            edit.line = (edit.line + by) & 3;
        }
        self.sign_load(lp);
    }
    /// The edited line's text.
    pub(in crate::game::client_side) fn sign_current(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<String> {
        let edit = self.client.sign_edit.as_ref()?;
        let BlockEntity::Sign(sign) = lp.common.lv.world.block_entities.get(&edit.pos)? else {
            return None;
        };
        let side = if edit.front { &sign.front } else { &sign.back };
        Some(side.lines[edit.line].clone())
    }
    /// `EditBox.setValue` from the line now being edited.
    pub(in crate::game::client_side) fn sign_load(&mut self, lp: &mut crate::game::ClientTurn) {
        let Some(text) = self.sign_current(lp) else {
            return;
        };
        if let Some(edit) = self.client.sign_edit.as_mut() {
            edit.edit.set_value(&text);
        }
    }
    /// The box's text onto the editor's lines and the sign
    /// (`AbstractSignEditScreen.setMessage`), when it still fits the line.
    pub(in crate::game::client_side) fn sign_write(&mut self, lp: &mut crate::game::ClientTurn) {
        let Some(edit) = self.client.sign_edit.as_ref() else {
            return;
        };
        let (pos, front, line, value) = (edit.pos, edit.front, edit.line, edit.edit.value.clone());
        if !self.sign_fits(lp, &value) {
            return;
        }
        if let Some(edit) = self.client.sign_edit.as_mut() {
            edit.lines[line].clone_from(&value);
        }
        let Some(BlockEntity::Sign(sign)) = lp.common.lv.world.block_entities.get_mut(&pos) else {
            return;
        };
        let side = if front {
            &mut sign.front
        } else {
            &mut sign.back
        };
        side.lines[line] = value;
    }
    /// TextFieldHelper: `font.width(s) <= maxTextLineWidth`.
    pub(in crate::game::client_side) fn sign_fits(
        &self,
        lp: &crate::game::ClientTurn,
        value: &str,
    ) -> bool {
        let Some(edit) = self.client.sign_edit.as_ref() else {
            return false;
        };
        let Some(BlockEntity::Sign(sign)) = lp.common.lv.world.block_entities.get(&edit.pos) else {
            return false;
        };
        HudBatch::text_width(&self.client.gui.atlas, value) <= sign.max_line_width()
    }
    /// Edit the line, then keep the result only when it still fits.
    pub(in crate::game::client_side) fn sign_change(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        f: impl FnOnce(&mut EditBox),
    ) {
        let before = self
            .client
            .sign_edit
            .as_ref()
            .map(|e| (e.edit.value.clone(), e.edit.cursor, e.edit.highlight));
        if let Some(edit) = self.client.sign_edit.as_mut() {
            f(&mut edit.edit);
            let clean = sunrise_game_data::text::strip_formatting(&edit.edit.value);
            if clean != edit.edit.value {
                let n = sunrise_client::ui::char_len(&clean);
                edit.edit.value = clean;
                edit.edit.cursor = edit.edit.cursor.min(n);
                edit.edit.highlight = edit.edit.highlight.min(n);
            }
        }
        self.sign_keep(lp, before);
    }
    /// Write the box when the line still fits; otherwise put the old text back.
    pub(in crate::game::client_side) fn sign_keep(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        before: Option<(String, usize, usize)>,
    ) {
        let value = self
            .client
            .sign_edit
            .as_ref()
            .map(|e| e.edit.value.clone())
            .unwrap_or_default();
        if self.sign_fits(lp, &value) {
            self.sign_write(lp);
        } else if let (Some(edit), Some((value, cursor, highlight))) =
            (self.client.sign_edit.as_mut(), before)
        {
            edit.edit.value = value;
            edit.edit.cursor = cursor;
            edit.edit.highlight = highlight;
        }
    }
    /// `TextFieldHelper.keyPressed`'s shortcuts on the edited line. Paste
    /// reads `getClipboardContents` before `insertText`. A paste that would
    /// pass the sign's width is refused whole.
    pub(in crate::game::client_side) fn sign_shortcut(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        shortcut: sunrise_client::clipboard::EditShortcut,
    ) {
        if shortcut == sunrise_client::clipboard::EditShortcut::Paste {
            let raw = sunrise_client::clipboard::Clipboard::get(&mut self.client.clipboard.0);
            let text = sunrise_client::clipboard::helper_clipboard_contents(&raw);
            self.sign_change(lp, |edit| edit.insert_text(&text));
            return;
        }
        let before = self
            .client
            .sign_edit
            .as_ref()
            .map(|e| (e.edit.value.clone(), e.edit.cursor, e.edit.highlight));
        if let Some(edit) = self.client.sign_edit.as_mut() {
            edit.edit.shortcut(shortcut, &mut self.client.clipboard.0);
            let clean = sunrise_game_data::text::strip_formatting(&edit.edit.value);
            if clean != edit.edit.value {
                let n = sunrise_client::ui::char_len(&clean);
                edit.edit.value = clean;
                edit.edit.cursor = edit.edit.cursor.min(n);
                edit.edit.highlight = edit.edit.highlight.min(n);
            }
        }
        self.sign_keep(lp, before);
    }
    pub(in crate::game) fn sign_edit_press_child(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        tag: u64,
    ) -> bool {
        if tag != 0 || self.client.sign_edit.is_none() {
            return false;
        }
        self.play_audio_button_click(lp);
        self.close_sign_editor(lp);
        true
    }
    /// Done button (`this.width / 2 - 100, this.height / 4 + 144`, 200x20),
    /// or a click on a line (`EditBox.onClick`).
    pub(in crate::game::client_side) fn sign_edit_click(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        size: [u32; 2],
    ) -> bool {
        let (w, h) = self.gui_frame_for(size).size();
        let (x, y) = done_button(w, h);
        let (mx, my) = self.client.cursor;
        if mx >= x && mx < x + 200.0 && my >= y && my < y + 20.0 {
            self.play_audio_button_click(lp);
            self.close_sign_editor(lp);
            return true;
        }
        let Some((cx, top, line_height, max_width, lines)) = self.sign_lines(lp, w) else {
            return false;
        };
        let shift = self.has_shift_down();
        for i in 0..lines.len() {
            let ly = top + i as f32 * line_height;
            let left = cx - max_width / 2.0;
            if mx < left || mx >= left + max_width || my < ly || my >= ly + line_height {
                continue;
            }
            let current = self.client.sign_edit.as_ref().map(|e| e.line);
            if current != Some(i) {
                self.sign_move_line(lp, (i + 4 - current.unwrap_or(0)) & 3);
            }
            let value = self
                .client
                .sign_edit
                .as_ref()
                .map(|e| e.edit.value.clone())
                .unwrap_or_default();
            let lw = HudBatch::text_width(&self.client.gui.atlas, &value);
            let text_x = cx - (lw as i32 / 2) as f32;
            if let Some(edit) = self.client.sign_edit.as_mut() {
                edit.edit.x = text_x;
                edit.edit.y = ly;
                edit.edit.width = max_width;
                edit.edit.click(&self.client.gui.atlas, mx, shift, false);
            }
            self.sign_write(lp);
            return true;
        }
        false
    }
    /// Centre x, the first line's y, the line height, the width limit and the four lines.
    pub(in crate::game::client_side) fn sign_lines(
        &self,
        lp: &crate::game::ClientTurn,
        width: f32,
    ) -> Option<(f32, f32, f32, f32, Vec<String>)> {
        let edit = self.client.sign_edit.as_ref()?;
        let BlockEntity::Sign(sign) = lp.common.lv.world.block_entities.get(&edit.pos)? else {
            return None;
        };
        let text = if edit.front { &sign.front } else { &sign.back };
        let line_height = sign.line_height();
        let y = if sign.hanging { 125.0 } else { 90.0 };
        let top = y - (4.0 * line_height / 2.0).floor();
        Some((
            width / 2.0,
            top,
            line_height,
            sign.max_line_width(),
            text.lines.to_vec(),
        ))
    }
    pub(in crate::game::client_side) fn draw_sign_editor(
        &self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
    ) {
        let Some(edit) = &self.client.sign_edit else {
            return;
        };
        let Some(BlockEntity::Sign(sign)) = lp.common.lv.world.block_entities.get(&edit.pos) else {
            return;
        };
        self.render_transparent_background(lp, "sign_editor", batch);
        let atlas = &self.client.gui.atlas;
        let (w, h) = (batch.width, batch.height);
        let (key, fallback) = if sign.hanging {
            ("hanging_sign.edit", "Edit Hanging Sign Message")
        } else {
            ("sign.edit", "Edit Sign Message")
        };
        let title = self.translate_with_fallback(key, fallback);
        // SignEditScreen / HangingSignEditScreen: their title.
        sunrise_client::widgets::begin_screen(|| {
            sunrise_client::widgets::ScreenInfo::new("sign_edit", title.clone())
        });
        let tw = HudBatch::text_width(atlas, &title);
        batch.text(atlas, &title, (w - tw) / 2.0, 40.0, u32::MAX, true);
        let facts = self.common.res.facts();
        let block = facts.get(lp.common.lv.world.block(edit.pos.0, edit.pos.1, edit.pos.2));
        let wood = facts.wood_type(&block.name).unwrap_or("oak");
        let cx = w / 2.0;
        let y = if sign.hanging {
            // HangingSignEditScreen: 16x16 texture scaled 4.5 at (0, -13).
            let s = 4.5;
            batch.sprite_scaled(
                atlas,
                &editor_sprite("hanging_signs", wood),
                cx - 8.0 * s,
                125.0 - 13.0 - 8.0 * s,
                16.0 * s,
                16.0 * s,
                u32::MAX,
            );
            125.0
        } else {
            // SignEditScreen: 24x26 texture scaled 3.9 at (0, 27); wall signs show 12 rows.
            let s = 3.9;
            let wall = block.sign_form().is_some_and(|f| f.wall);
            let rows = if wall { 12.0 } else { 26.0 };
            if let Some(mut r) = atlas.sprites.get(&editor_sprite("signs", wood)).copied() {
                r.v1 = r.v0 + (r.v1 - r.v0) * rows / 26.0;
                batch.rect_uv(
                    cx - 12.0 * s,
                    90.0 + 27.0 - 13.0 * s,
                    24.0 * s,
                    rows * s,
                    r,
                    u32::MAX,
                );
            }
            90.0
        };
        let text = if edit.front { &sign.front } else { &sign.back };
        let color = if text.glowing {
            text.text_color()
        } else {
            text.dark_color()
        };
        let color = rgba((color >> 16) as u8, (color >> 8) as u8, color as u8, 255);
        let line_height = sign.line_height();
        let midpoint = (4.0 * line_height / 2.0).floor();
        for (i, line) in text.lines.iter().enumerate() {
            let shown = if i == edit.line {
                edit.edit.value.as_str()
            } else {
                line.as_str()
            };
            let lw = HudBatch::text_width(atlas, shown);
            let x = cx - (lw as i32 / 2) as f32;
            let ly = y + i as f32 * line_height - midpoint;
            batch.text(atlas, shown, x, ly, color, false);
            if i != edit.line {
                continue;
            }
            let value = &edit.edit.value;
            if edit.edit.cursor != edit.edit.highlight {
                let (a, b) = (
                    edit.edit.cursor.min(edit.edit.highlight),
                    edit.edit.cursor.max(edit.edit.highlight),
                );
                let pre: String = value.chars().take(a).collect();
                let sel: String = value.chars().skip(a).take(b - a).collect();
                batch.text_highlight(
                    atlas,
                    (
                        x + HudBatch::text_width(atlas, &pre),
                        ly,
                        HudBatch::text_width(atlas, &sel),
                        line_height,
                    ),
                    true,
                );
            }
            let pre: String = value.chars().take(edit.edit.cursor).collect();
            let caret_x = x + HudBatch::text_width(atlas, &pre);
            if edit.edit.cursor_visible() {
                batch.fill(atlas, caret_x, ly, 1.0, line_height, color);
            }
            sunrise_client::preedit::report_caret(caret_x, ly, line_height);
        }
        draw_done_button(batch, atlas, self.client.cursor, w, h);
        self.draw_overlay_mounted_widgets(lp, batch, "sign_editor");
    }
}

fn draw_done_button(
    batch: &mut HudBatch,
    atlas: &sunrise_client::hud::HudAtlas,
    cursor: (f32, f32),
    w: f32,
    h: f32,
) {
    let (bx, by) = done_button(w, h);
    let hover = sunrise_client::ui::hovered(cursor, bx, by, 200.0, 20.0);
    sunrise_client::widgets::with_native_action(0, || {
        sunrise_client::ui::button(
            batch,
            atlas,
            bx,
            by,
            200.0,
            20.0,
            &sunrise_game_data::text::Text::literal(done_label()),
            true,
            hover,
        );
    });
}

#[cfg(test)]
pub(in crate::game) mod tests {
    #[test]
    fn done_button_sits_on_whole_gui_pixels() {
        // `width / 2 - 100, height / 4 + 144` in ints: 334 high is 83 + 144.
        assert_eq!(super::done_button(427.0, 334.0), (113.0, 227.0));
        assert_eq!(super::done_button(320.0, 240.0), (60.0, 204.0));
    }

    /// The Done button said "Done" in every language (#1927).
    #[test]
    fn done_button_reads_the_selected_language() {
        use sunrise_game_data::lang::{Language, ResourceSource, scoped};
        struct Vanilla;
        impl ResourceSource for Vanilla {
            fn read(&self, path: &str) -> Option<Vec<u8>> {
                match path {
                    "assets/minecraft/lang/en_us.json" => Some(br#"{"gui.done": "Done"}"#.to_vec()),
                    "assets/minecraft/lang/de_de.json" => {
                        Some(br#"{"gui.done": "Fertig"}"#.to_vec())
                    }
                    _ => None,
                }
            }
        }
        for (code, want) in [("de_de", "Fertig"), ("en_us", "Done")] {
            let (label, missed) = scoped(Language::load(&[&Vanilla], code), super::done_label);
            assert_eq!(label, want, "{code}");
            assert!(missed.is_empty(), "{code}: {missed:?}");
        }
    }

    #[test]
    fn done_button_highlights_narrates_and_requests_hand_on_hover() {
        use sunrise_client::{
            hud::{GuiSprite, HudAtlas, HudBatch, Rect},
            widgets::{self, Cursor, ScreenInfo},
        };
        let mut atlas =
            HudAtlas::build(&sunrise_assets::resource_source::ResourceSource::directory(
                "/nonexistent/sunrise-test-assets".into(),
            ))
            .unwrap();
        for (n, name) in ["widget/button", "widget/button_highlighted"]
            .into_iter()
            .enumerate()
        {
            atlas.gui.insert(
                name.into(),
                GuiSprite::Present {
                    rect: Rect {
                        u0: n as f32 / 4.0,
                        v0: 0.0,
                        u1: (n as f32 + 0.5) / 4.0,
                        v1: 0.25,
                        w: 16,
                        h: 16,
                    },
                    scaling: None,
                },
            );
        }
        let saved = widgets::take();
        widgets::set_narrating(true);
        let (bx, by) = super::done_button(320.0, 240.0);
        let mut frame = 710;
        for (cursor, expect_u0, expect_cursor, expect_hovered) in [
            ((0.0, 0.0), 0.0, Cursor::Arrow, false),
            ((bx + 10.0, by + 10.0), 0.25, Cursor::PointingHand, true),
        ] {
            frame += 1;
            widgets::end_frame(frame);
            widgets::begin_screen(|| ScreenInfo::new("sign_editor", "Edit Sign Message"));
            let _ = widgets::take_cursor();
            let mut batch = HudBatch::scratch([320, 240]);
            super::draw_done_button(&mut batch, &atlas, cursor, 320.0, 240.0);
            assert_eq!(widgets::take_cursor(), expect_cursor);
            let sprite_u0 = batch.vertices.iter().find(|v| v.text == 0).map(|v| v.uv[0]);
            assert_eq!(sprite_u0, Some(expect_u0));
            frame += 1;
            widgets::end_frame(frame);
            let recorded = widgets::last();
            assert_eq!(recorded.len(), 1);
            assert_eq!(
                [recorded[0].x, recorded[0].y, recorded[0].w, recorded[0].h],
                [bx, by, 200.0, 20.0]
            );
            assert!(recorded[0].enabled);
            let narration = widgets::take_last_narration();
            assert_eq!(narration.items.len(), 1);
            assert_eq!(narration.items[0].hovered, Some(expect_hovered));
        }
        widgets::set_narrating(false);
        widgets::put(saved);
    }
}
