//! The edit screens of the game master blocks (`StructureBlockEditScreen`,
//! `JigsawBlockEditScreen`, `TestBlockEditScreen`,
//! `TestInstanceBlockEditScreen`): one screen that runs an [`Editor`], which
//! lays out its widgets, takes their presses and builds the packet for the
//! server. The screens change the client's copy of the block entity as they
//! are used, as vanilla's do, so the box preview follows them.
use super::Screen;
use sunrise_client::{
    hud::{HudBatch, rgba},
    ui::{self, EditBox},
};
use sunrise_game_data::text::Text;
use sunrise_level::containers::BlockEntity;
use sunrise_protocol::packets::play::Serverbound as S;
use winit::keyboard::KeyCode;

pub(in crate::game) type Pos = (i32, i32, i32);

/// `Screen.extractRenderState`'s grey for the labels: `-6250336`.
pub(in crate::game) const LABEL: u32 = 0xFFA0_A0A0;

/// A widget of an edit screen at GUI pixels.
pub(in crate::game) enum Item {
    Label {
        text: Text,
        x: f32,
        y: f32,
        /// Right-aligned at `x` (the labels beside the right-hand buttons).
        right: bool,
    },
    Title {
        text: Text,
        y: f32,
    },
    Edit {
        index: usize,
        x: f32,
        y: f32,
        w: f32,
    },
    Button {
        id: u8,
        x: f32,
        y: f32,
        w: f32,
        label: Text,
        active: bool,
    },
    /// A multi-line message (`FittingMultiLineTextWidget`), wrapped to `w`
    /// and cut to what fits `h`.
    Info {
        text: Text,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    /// An `AbstractSliderButton`: `value` is 0..1.
    Slider {
        id: u8,
        x: f32,
        y: f32,
        w: f32,
        label: Text,
        value: f32,
    },
}

/// What a press on a button does to the screen.
pub enum Outcome {
    Stay,
    /// Send the packet and close.
    Send(S),
    /// Send the packets in order and close.
    SendAll(Vec<S>),
    /// Close, after the editor reverted what it changed.
    Cancel,
}

/// One edit screen's widgets and rules.
pub(in crate::game) trait Editor {
    /// The text boxes, in tab order.
    fn edits(&mut self) -> &mut [EditBox];
    /// The widgets for the block entity as it is now, in a `w`×`h` screen.
    fn items(&self, entity: &BlockEntity, w: f32, h: f32) -> Vec<Item>;
    /// A button pressed (`shift` held), possibly changing the entity.
    fn press(
        &mut self,
        entity: &mut BlockEntity,
        pos: Pos,
        id: u8,
        shift: bool,
        alt: bool,
    ) -> Outcome;
    /// The screen opened: packets it sends first (`init`).
    fn opened(&mut self, _entity: &BlockEntity, _pos: Pos) -> Vec<S> {
        Vec::new()
    }
    /// The text of box `edit` changed (`EditBox.setResponder`): packets to send.
    fn edited(&mut self, _edit: usize, _pos: Pos) -> Vec<S> {
        Vec::new()
    }
    /// A status from the server (`ClientboundTestInstanceBlockStatus`).
    fn status(&mut self, _entity: &BlockEntity, _status: Text, _size: Option<[i32; 3]>) {}
    /// A slider moved to `value` (0..1).
    fn slide(&mut self, _id: u8, _value: f32) {}
    /// Done: the packet that carries the screen's values.
    fn done(&mut self, entity: &mut BlockEntity, pos: Pos) -> Outcome;
    /// Cancel: put the block entity back.
    fn cancel(&mut self, entity: &mut BlockEntity);
    /// Whether the box takes the typed character (`EditBox.charTyped`).
    fn accepts(&self, _edit: usize, _current: &str, _cursor: usize, _c: char) -> bool {
        true
    }
    /// The box's tooltip (`EditBox.setTooltip`), if it has one.
    fn edit_tooltip(&self, _edit: usize) -> Option<Text> {
        None
    }
    /// Whether Enter is Done (a screen with its own `keyPressed`).
    fn enter_confirms(&self) -> bool {
        true
    }
    /// The box that has the focus when the screen opens.
    fn initial_focus(&self) -> usize {
        0
    }
}

/// The open edit screen.
pub(in crate::game) struct BlockEditScreen {
    pub(in crate::game) pos: Pos,
    pub(in crate::game) editor: Box<dyn Editor>,
    /// The text box with the focus, and which of them show.
    focus: Option<usize>,
    /// The text of each box when the screen last looked, to see what changed.
    values: Vec<String>,
    /// The slider being dragged: its id and the x and width it is drawn at.
    dragging: Option<(u8, f32, f32)>,
}

impl BlockEditScreen {
    pub(in crate::game::client_side) fn new(pos: Pos, editor: Box<dyn Editor>) -> Self {
        let focus = Some(editor.initial_focus());
        Self {
            pos,
            editor,
            focus,
            values: Vec::new(),
            dragging: None,
        }
    }
    /// Whether one of the block's text boxes has the keyboard's focus: the
    /// window asks the OS for an input method only then.
    pub(in crate::game::client_side) fn text_focused(&self) -> bool {
        self.focus.is_some()
    }
}

/// `WidgetTooltipHolder.refreshTooltipForNextRenderPass`: hovering or keyboard focus shows it.
fn edit_tooltip(
    atlas: &sunrise_client::hud::HudAtlas,
    editor: &dyn Editor,
    items: &[Item],
    cursor: (f32, f32),
    focus: Option<usize>,
    keyboard: bool,
    virtual_pointer: bool,
) -> Option<(Vec<Text>, [f32; 4], ui::WidgetTooltipPositioner)> {
    let mut hovered = None;
    for item in items {
        if let Item::Edit { index, x, y, w } = item {
            let hover = !virtual_pointer && ui::hovered(cursor, *x, *y, *w, 20.0);
            let is_focused = focus == Some(*index);
            if let Some(positioner) = ui::widget_tooltip_display(hover, is_focused, keyboard)
                && let Some(tip) = editor.edit_tooltip(*index)
            {
                // `Tooltip.splitTooltip` uses 170 GUI pixels, including translated text.
                let tooltip = (
                    atlas.font.split(&tip, 170.0),
                    [*x, *y, *w, 20.0],
                    positioner,
                );
                // `GuiGraphicsExtractor.setTooltipForNextFrame`: the focused widget wins.
                if is_focused && keyboard {
                    return Some(tooltip);
                }
                hovered = Some(tooltip);
            }
        }
    }
    hovered
}

impl crate::game::ClientGame<'_> {
    /// `LocalPlayer.open*Block`: the edit screen for the block entity at
    /// `pos`.
    pub(in crate::game::client_side) fn open_block_editor(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        pos: Pos,
        editor: Box<dyn Editor>,
    ) {
        let mut screen = BlockEditScreen::new(pos, editor);
        let opening = lp
            .common
            .lv
            .world
            .block_entities
            .get(&pos)
            .map(|entity| screen.editor.opened(entity, pos))
            .unwrap_or_default();
        screen.values = screen
            .editor
            .edits()
            .iter()
            .map(|e| e.value.clone())
            .collect();
        self.client.block_editor.0 = Some(screen);
        self.set_screen(lp, Screen::BlockEditor);
        self.capture(lp, false);
        for packet in opening {
            self.send(lp, packet);
        }
    }

    /// A use of a game master block on a server's client, which opens the
    /// screen itself (`BlockEntity.usedBy`) while the server only answers the
    /// click. The block at `pos`, when the player may use it.
    pub(in crate::game::client_side) fn open_block_editor_if_editable(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        pos: Pos,
    ) {
        if !self.common.can_use_game_master_blocks(&lp.common) {
            return;
        }
        match lp.common.lv.world.block_entities.get(&pos) {
            Some(BlockEntity::StructureBlock(_)) => self.open_structure_block(lp, pos),
            Some(BlockEntity::JigsawBlock(_)) => self.open_jigsaw_block(lp, pos),
            Some(BlockEntity::TestBlock(_)) => self.open_test_block(lp, pos),
            Some(BlockEntity::TestInstanceBlock(_)) => self.open_test_instance_block(lp, pos),
            _ => {}
        }
    }

    pub fn close_block_editor(&mut self, lp: &mut crate::game::ClientTurn) {
        self.client.block_editor.0 = None;
        self.set_screen(lp, Screen::Playing);
        self.capture(lp, true);
    }

    /// Test-only helper: open a `Screen::BlockEditor` whose layout has two buttons with identical
    /// original bounds (`id = 1` "Alpha", `id = 2` "Beta") and a slider (`id = 3` "Gain"), logging
    /// every native `press(id)` and `slide(id)` invocation for selected-child dispatch tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn open_test_coincident_block_editor(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        pos: Pos,
    ) -> std::sync::Arc<std::sync::Mutex<Vec<String>>> {
        struct CoincidentEditor {
            log: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
            slider: f32,
            second_slider: f32,
        }
        impl Editor for CoincidentEditor {
            fn edits(&mut self) -> &mut [EditBox] {
                &mut []
            }
            fn items(&self, _entity: &BlockEntity, _w: f32, _h: f32) -> Vec<Item> {
                vec![
                    Item::Button {
                        id: 1,
                        x: 100.0,
                        y: 100.0,
                        w: 80.0,
                        label: Text::literal("Alpha"),
                        active: true,
                    },
                    Item::Button {
                        id: 2,
                        x: 100.0,
                        y: 100.0,
                        w: 80.0,
                        label: Text::literal("Beta"),
                        active: true,
                    },
                    Item::Slider {
                        id: 3,
                        x: 100.0,
                        y: 140.0,
                        w: 100.0,
                        label: Text::literal("Gain"),
                        value: self.slider,
                    },
                    Item::Slider {
                        id: 4,
                        x: 100.0,
                        y: 164.0,
                        w: 100.0,
                        label: Text::literal("Mix"),
                        value: self.second_slider,
                    },
                ]
            }
            fn press(
                &mut self,
                _entity: &mut BlockEntity,
                _pos: Pos,
                id: u8,
                _shift: bool,
                _alt: bool,
            ) -> Outcome {
                self.log.lock().unwrap().push(format!("button:{id}"));
                Outcome::Stay
            }
            fn slide(&mut self, id: u8, value: f32) {
                if id == 4 {
                    self.second_slider = value;
                } else {
                    self.slider = value;
                }
                self.log.lock().unwrap().push(format!("slider:{id}"));
            }
            fn done(&mut self, _entity: &mut BlockEntity, _pos: Pos) -> Outcome {
                Outcome::Stay
            }
            fn cancel(&mut self, _entity: &mut BlockEntity) {}
        }
        use sunrise_level::structure_block::{StructureBlock, StructureMode};

        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        lp.common
            .lv
            .world
            .block_entities
            .get_or_insert_with(pos, || {
                BlockEntity::StructureBlock(Box::new(StructureBlock::new(StructureMode::Load)))
            });
        self.open_block_editor(
            lp,
            pos,
            Box::new(CoincidentEditor {
                log: std::sync::Arc::clone(&log),
                slider: 0.25,
                second_slider: 0.5,
            }),
        );
        log
    }

    /// Run `f` on the open screen with its block entity; the screen closes
    /// when the block is gone (`BlockEntity` removed).
    fn with_block_editor<R>(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        f: impl FnOnce(&mut BlockEditScreen, &mut BlockEntity) -> R,
    ) -> Option<R> {
        let mut screen = self.client.block_editor.0.take()?;
        let result = lp
            .common
            .lv
            .world
            .block_entities
            .get_mut(&screen.pos)
            .map(|entity| f(&mut screen, entity));
        if result.is_some() {
            self.client.block_editor.0 = Some(screen);
        } else {
            self.set_screen(lp, Screen::Playing);
            self.capture(lp, true);
        }
        result
    }

    fn block_editor_outcome(&mut self, lp: &mut crate::game::ClientTurn, outcome: Outcome) {
        match outcome {
            Outcome::Stay => {}
            Outcome::Send(packet) => {
                if self.client.remote.is_some() {
                    self.send(lp, packet);
                } else {
                    log::warn!("Sunrise: ignoring block editor submit without a server connection");
                }
                self.close_block_editor(lp);
            }
            Outcome::SendAll(packets) => {
                for packet in packets {
                    self.send(lp, packet);
                }
                self.close_block_editor(lp);
            }
            Outcome::Cancel => self.close_block_editor(lp),
        }
    }

    pub(in crate::game::client_side) fn draw_block_editor(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
    ) {
        let cursor = self.client.cursor;
        let Some(items) = self.with_block_editor(lp, |s, e| {
            let items = s.editor.items(e, batch.width, batch.height);
            for (i, edit) in s.editor.edits().iter_mut().enumerate() {
                edit.focused = s.focus == Some(i);
            }
            items
        }) else {
            self.draw_screen_phase(
                lp,
                batch,
                sunrise_client::screen_draw::RenderPhase::Background,
            );
            self.draw_screen_phase(
                lp,
                batch,
                sunrise_client::screen_draw::RenderPhase::Foreground,
            );
            return;
        };
        let atlas = &self.client.gui.atlas;
        let w = batch.width;
        batch.fill_gradient_target(
            atlas,
            rgba(0x10, 0x10, 0x10, 0xC0),
            rgba(0x10, 0x10, 0x10, 0xD0),
        );
        self.draw_deferred_subtitles(batch);
        self.draw_screen_phase(
            lp,
            batch,
            sunrise_client::screen_draw::RenderPhase::Background,
        );
        let Some(mut screen) = self.client.block_editor.0.take() else {
            self.draw_screen_phase(
                lp,
                batch,
                sunrise_client::screen_draw::RenderPhase::Foreground,
            );
            return;
        };
        // Buttons first, then the labels and boxes, as `Screen` renders its
        // widgets before the screen draws its own.
        for item in &items {
            if let Item::Button {
                id,
                x,
                y,
                w: bw,
                label,
                active,
            } = item
            {
                let hover = ui::hovered(cursor, *x, *y, *bw, 20.0);
                sunrise_client::widgets::with_native_action(u64::from(*id), || {
                    ui::button(batch, atlas, *x, *y, *bw, 20.0, label, *active, hover);
                });
            }
        }
        for item in &items {
            match item {
                Item::Title { text, y } => {
                    let tw = atlas.font.width_text(text);
                    batch.text_styled(
                        atlas,
                        text,
                        (w / 2.0 - tw / 2.0).floor(),
                        *y,
                        u32::MAX,
                        true,
                    );
                }
                Item::Label { text, x, y, right } => {
                    let x = if *right {
                        x - atlas.font.width_text(text)
                    } else {
                        *x
                    };
                    batch.text_styled(atlas, text, x, *y, LABEL, true);
                }
                Item::Edit { index, x, y, w: ew } => {
                    if let Some(edit) = screen.editor.edits().get_mut(*index) {
                        (edit.x, edit.y, edit.width, edit.height) = (*x, *y, *ew, 20.0);
                        sunrise_client::widgets::with_native_action(
                            (2 << 32) | (*index as u64),
                            || {
                                edit.draw(batch, atlas, None);
                            },
                        );
                    }
                }
                Item::Button { .. } => {}
                Item::Info {
                    text,
                    x,
                    y,
                    w: iw,
                    h: ih,
                } => {
                    let lines = atlas.font.wrap_components(text, *iw as i32);
                    for (i, line) in lines.iter().take((*ih / 9.0) as usize).enumerate() {
                        batch.text_styled(atlas, line, *x, *y + i as f32 * 9.0, u32::MAX, true);
                    }
                }
                Item::Slider {
                    id,
                    x,
                    y,
                    w: sw,
                    label,
                    value,
                } => {
                    let hover = ui::hovered(cursor, *x, *y, *sw, 20.0);
                    let dragging = screen.dragging.is_some_and(|(d, _, _)| d == *id);
                    sunrise_client::widgets::with_native_action((1 << 32) | u64::from(*id), || {
                        ui::slider(
                            batch, atlas, *x, *y, *sw, label, *value, hover, true, dragging,
                        );
                    });
                }
            }
        }
        self.client.block_editor.0 = Some(screen);
        self.draw_screen_phase(
            lp,
            batch,
            sunrise_client::screen_draw::RenderPhase::Foreground,
        );
        let screen = self.client.block_editor.0.as_ref().unwrap();
        // The focus navigator's pointer is hidden, not an actual mouse hover.
        let navigation_focus = self.screen_focus_rect();
        let focus = navigation_focus.map_or(screen.focus, |rect| {
            items.iter().find_map(|item| match item {
                Item::Edit { index, x, y, w } if [*x, *y, *w, 20.0] == rect => Some(*index),
                _ => None,
            })
        });
        if let Some((lines, rect, positioner)) = edit_tooltip(
            atlas,
            screen.editor.as_ref(),
            &items,
            cursor,
            focus,
            self.client.narration.input_type().is_keyboard(),
            navigation_focus.is_some(),
        ) {
            ui::tooltip_widget_styled(batch, atlas, &lines, None, positioner, cursor, rect);
        }
    }

    pub(in crate::game::client_side) fn block_editor_click(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> bool {
        let size = self
            .client
            .renderer
            .0
            .as_ref()
            .map_or([1, 1], |r| [r.config.width, r.config.height]);
        let (w, h) = self.gui_frame_for(size).size();
        let cursor = self.client.cursor;
        let shift = self.has_shift_down();
        let alt = self.client.keys.raw(&KeyCode::AltLeft);
        let atlas_click = |game: &crate::game::ClientGame<'_>, edit: &mut EditBox| {
            edit.click(&game.client.gui.atlas, cursor.0, false, false);
        };
        let Some(items) = self.with_block_editor(lp, |s, e| s.editor.items(e, w, h)) else {
            return false;
        };
        // The widgets in the order they were added: the last on top.
        for item in items.iter().rev() {
            match item {
                Item::Button {
                    id,
                    x,
                    y,
                    w,
                    active,
                    ..
                } if *active && ui::hovered(cursor, *x, *y, *w, 20.0) => {
                    self.play_audio_button_click(lp);
                    let id = *id;
                    if let Some(outcome) = self.with_block_editor(lp, |s, e| {
                        let pos = s.pos;
                        s.editor.press(e, pos, id, shift, alt)
                    }) {
                        self.block_editor_outcome(lp, outcome);
                    }
                    return true;
                }
                Item::Slider { id, x, y, w, .. } if ui::hovered(cursor, *x, *y, *w, 20.0) => {
                    let (id, x, w) = (*id, *x, *w);
                    let value = ui::slider_value(x, w, cursor.0) as f32;
                    if let Some(mut screen) = self.client.block_editor.0.take() {
                        screen.dragging = Some((id, x, w));
                        screen.editor.slide(id, value);
                        self.client.block_editor.0 = Some(screen);
                    }
                    return true;
                }
                Item::Edit { index, x, y, w } if ui::hovered(cursor, *x, *y, *w, 20.0) => {
                    let index = *index;
                    if let Some(mut screen) = self.client.block_editor.0.take() {
                        screen.focus = Some(index);
                        if let Some(edit) = screen.editor.edits().get_mut(index) {
                            (edit.x, edit.width) = (*x, *w);
                            atlas_click(self, edit);
                        }
                        self.client.block_editor.0 = Some(screen);
                    }
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    /// Directly activate the selected BlockEditor child by its bound native action tag without
    /// coordinate re-hit-testing. Remapped coordinates are used only to interpret slider/edit value.
    /// `capture_drag` is true only for a live primary-button pointer press, so a programmatic
    /// `press(id)` never retargets an in-flight physical slider drag.
    pub(in crate::game) fn block_editor_press_child(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        tag: u64,
        mapped_cursor: (f32, f32),
        original_rect: [f32; 4],
        capture_drag: bool,
    ) -> bool {
        let kind = tag >> 32;
        let payload = (tag & 0xFFFF_FFFF) as usize;
        let shift = self.has_shift_down();
        let alt = self.client.keys.raw(&KeyCode::AltLeft);
        match kind {
            0 => {
                let id = payload as u8;
                self.play_audio_button_click(lp);
                if let Some(outcome) = self.with_block_editor(lp, |s, e| {
                    let pos = s.pos;
                    s.editor.press(e, pos, id, shift, alt)
                }) {
                    self.block_editor_outcome(lp, outcome);
                    true
                } else {
                    false
                }
            }
            1 => {
                let id = payload as u8;
                let (x, w) = (original_rect[0], original_rect[2]);
                let value = ui::slider_value(x, w, mapped_cursor.0) as f32;
                let Some(mut screen) = self.client.block_editor.0.take() else {
                    return false;
                };
                if capture_drag {
                    screen.dragging = Some((id, x, w));
                }
                screen.editor.slide(id, value);
                self.client.block_editor.0 = Some(screen);
                true
            }
            2 => {
                let index = payload;
                let Some(mut screen) = self.client.block_editor.0.take() else {
                    return false;
                };
                let ok = if let Some(edit) = screen.editor.edits().get_mut(index) {
                    screen.focus = Some(index);
                    (edit.x, edit.width) = (original_rect[0], original_rect[2]);
                    edit.click(&self.client.gui.atlas, mapped_cursor.0, false, false);
                    true
                } else {
                    false
                };
                self.client.block_editor.0 = Some(screen);
                ok
            }
            _ => false,
        }
    }

    pub(in crate::game) fn block_editor_drag_child(
        &mut self,
        tag: u64,
        mapped_cursor: (f32, f32),
    ) -> bool {
        if (tag >> 32) != 1 {
            return false;
        }
        let target_id = (tag & 0xFFFF_FFFF) as u8;
        if let Some(screen) = self.client.block_editor.0.as_mut()
            && let Some((id, sx, sw)) = screen.dragging
            && id == target_id
        {
            screen
                .editor
                .slide(id, ui::slider_value(sx, sw, mapped_cursor.0) as f32);
            return true;
        }
        false
    }

    pub(in crate::game) fn block_editor_release_child(&mut self, tag: u64) -> bool {
        if (tag >> 32) != 1 {
            return false;
        }
        let target_id = (tag & 0xFFFF_FFFF) as u8;
        self.client
            .block_editor
            .0
            .as_mut()
            .is_some_and(|screen| match screen.dragging {
                Some((id, _, _)) if id == target_id => {
                    screen.dragging = None;
                    true
                }
                _ => false,
            })
    }

    pub(in crate::game) fn block_editor_cancel_drag(&mut self) {
        if let Some(screen) = self.client.block_editor.0.as_mut() {
            screen.dragging = None;
        }
    }

    /// The cursor moved with a slider held (`AbstractSliderButton.onDrag`).
    pub(in crate::game::client_side) fn block_editor_drag(&mut self) -> bool {
        let x = self.client.cursor.0;
        if let Some(screen) = self.client.block_editor.0.as_mut()
            && let Some((id, sx, sw)) = screen.dragging
        {
            screen.editor.slide(id, ui::slider_value(sx, sw, x) as f32);
            return true;
        }
        false
    }

    /// The left button released: a held slider lets go.
    pub(in crate::game::client_side) fn block_editor_release(&mut self) -> bool {
        self.client
            .block_editor
            .0
            .as_mut()
            .is_some_and(|screen| screen.dragging.take().is_some())
    }

    /// A key pressed on an edit screen: Enter is Done, Escape cancels, Tab
    /// moves between the boxes, the rest edits the focused one.
    pub(in crate::game::client_side) fn block_editor_key_code(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: KeyCode,
        shortcut: Option<sunrise_client::clipboard::EditShortcut>,
        text: Option<&str>,
    ) -> bool {
        let ctrl = self.has_control_down_with_quirk();
        let shift = self.has_shift_down();
        let types_text = self.types_text();
        let size = self
            .client
            .renderer
            .0
            .as_ref()
            .map_or([1, 1], |r| [r.config.width, r.config.height]);
        let (w, h) = self.gui_frame_for(size).size();
        match key {
            KeyCode::Escape => {
                let outcome = self
                    .with_block_editor(lp, |s, e| {
                        s.editor.cancel(e);
                        Outcome::Cancel
                    })
                    .unwrap_or(Outcome::Cancel);
                self.block_editor_outcome(lp, outcome);
                true
            }
            KeyCode::Enter | KeyCode::NumpadEnter => {
                let confirms = self
                    .client
                    .block_editor
                    .0
                    .as_ref()
                    .is_some_and(|s| s.editor.enter_confirms());
                if !confirms {
                    return false;
                }
                if let Some(outcome) = self.with_block_editor(lp, |s, e| {
                    let pos = s.pos;
                    s.editor.done(e, pos)
                }) {
                    self.block_editor_outcome(lp, outcome);
                }
                true
            }
            KeyCode::Tab => {
                self.with_block_editor(lp, |s, e| {
                    // The boxes on screen, in the order they were added.
                    let shown: Vec<usize> = s
                        .editor
                        .items(e, w, h)
                        .iter()
                        .filter_map(|i| match i {
                            Item::Edit { index, .. } => Some(*index),
                            _ => None,
                        })
                        .collect();
                    if shown.is_empty() {
                        return;
                    }
                    let at = s.focus.and_then(|f| shown.iter().position(|&i| i == f));
                    let next = match at {
                        None => 0,
                        Some(p) if shift => (p + shown.len() - 1) % shown.len(),
                        Some(p) => (p + 1) % shown.len(),
                    };
                    s.focus = Some(shown[next]);
                });
                false
            }
            _ => {
                let Some(mut screen) = self.client.block_editor.0.take() else {
                    return false;
                };
                let mut handled = false;
                if let Some(focus) = screen.focus
                    && let Some(edit) = screen.editor.edits().get_mut(focus)
                {
                    if let Some(shortcut) = shortcut {
                        edit.shortcut(shortcut, &mut self.client.clipboard.0);
                        handled = true;
                    } else {
                        handled = edit.key(key, ctrl, shift);
                        if !handled && types_text {
                            for c in text.unwrap_or("").chars() {
                                self.block_editor_type_into(&mut screen, focus, c);
                            }
                        }
                    }
                }
                self.client.block_editor.0 = Some(screen);
                self.block_editor_after_input(lp);
                handled
            }
        }
    }

    /// What typing changed: the boxes whose text differs from before tell
    /// the editor, which may have packets to send.
    fn block_editor_after_input(&mut self, lp: &mut crate::game::ClientTurn) {
        let Some(mut screen) = self.client.block_editor.0.take() else {
            return;
        };
        let pos = screen.pos;
        let now: Vec<String> = screen
            .editor
            .edits()
            .iter()
            .map(|e| e.value.clone())
            .collect();
        let mut packets = Vec::new();
        for (i, value) in now.iter().enumerate() {
            if screen.values.get(i) != Some(value) {
                packets.extend(screen.editor.edited(i, pos));
            }
        }
        screen.values = now;
        self.client.block_editor.0 = Some(screen);
        for packet in packets {
            self.send(lp, packet);
        }
    }

    /// A status for the open screen.
    pub(in crate::game::client_side) fn block_editor_status(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        status: Text,
        size: Option<[i32; 3]>,
    ) {
        let Some(mut screen) = self.client.block_editor.0.take() else {
            return;
        };
        if let Some(entity) = lp.common.lv.world.block_entities.get(&screen.pos) {
            screen.editor.status(entity, status, size);
        }
        screen.values = screen
            .editor
            .edits()
            .iter()
            .map(|e| e.value.clone())
            .collect();
        self.client.block_editor.0 = Some(screen);
    }

    fn block_editor_type_into(&mut self, screen: &mut BlockEditScreen, focus: usize, c: char) {
        if c.is_control() {
            return;
        }
        let Some(edit) = screen.editor.edits().get(focus) else {
            return;
        };
        let (value, cursor) = (edit.value.clone(), edit.cursor);
        if !screen.editor.accepts(focus, &value, cursor, c) {
            return;
        }
        if let Some(edit) = screen.editor.edits().get_mut(focus) {
            edit.insert_text(&c.to_string());
        }
    }

    /// Characters typed (`type TEXT` from the agent control): into the box
    /// with the focus.
    pub(in crate::game::client_side) fn block_editor_type(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        typed: &str,
    ) {
        let Some(mut screen) = self.client.block_editor.0.take() else {
            return;
        };
        if let Some(focus) = screen.focus {
            for c in typed.chars() {
                self.block_editor_type_into(&mut screen, focus, c);
            }
        }
        self.client.block_editor.0 = Some(screen);
        self.block_editor_after_input(lp);
    }
}

/// `Screen.isValidCharacterForName`: the characters an identifier takes,
/// with one `:` before any `/`, and `/` only after it.
pub(in crate::game) fn valid_character_for_name(current: &str, c: char, cursor: usize) -> bool {
    let colon = current.chars().position(|x| x == ':');
    let slash = current.chars().position(|x| x == '/');
    match c {
        ':' => slash.is_none_or(|s| cursor <= s) && colon.is_none(),
        '/' => colon.map_or(-1, |c| c as i64) < cursor as i64,
        '_' | '-' | '.' | 'a'..='z' | '0'..='9' => true,
        _ => false,
    }
}

/// `CycleButton.cycleValue`: the value `delta` steps on in `values`, wrapping;
/// a current value that is not in the list steps from -1.
pub(in crate::game) fn cycle<T: Copy + PartialEq>(values: &[T], current: T, delta: i32) -> T {
    let at = values
        .iter()
        .position(|v| *v == current)
        .map_or(-1, |i| i as i32);
    let len = values.len() as i32;
    values[(at + delta).rem_euclid(len) as usize]
}

/// `CommonComponents.OPTION_ON` / `OPTION_OFF`.
pub(in crate::game) fn on_off(on: bool) -> Text {
    Text::translate(if on { "options.on" } else { "options.off" }, &[])
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TooltipEditor;

    impl Editor for TooltipEditor {
        fn edits(&mut self) -> &mut [EditBox] {
            &mut []
        }
        fn items(&self, _entity: &BlockEntity, _w: f32, _h: f32) -> Vec<Item> {
            Vec::new()
        }
        fn press(
            &mut self,
            _entity: &mut BlockEntity,
            _pos: Pos,
            _id: u8,
            _shift: bool,
            _alt: bool,
        ) -> Outcome {
            Outcome::Stay
        }
        fn done(&mut self, _entity: &mut BlockEntity, _pos: Pos) -> Outcome {
            Outcome::Stay
        }
        fn cancel(&mut self, _entity: &mut BlockEntity) {}
        fn edit_tooltip(&self, edit: usize) -> Option<Text> {
            match edit {
                4 => Some(Text::literal(
                    "A long explanation of the selection priority that must wrap without losing any of its words.",
                )),
                5 => Some(Text::literal("Placement priority")),
                _ => None,
            }
        }
    }

    #[test]
    fn edit_tooltips_follow_hover_keyboard_and_hidden_navigation_pointer() {
        let atlas = sunrise_client::hud::HudAtlas::boot();
        let items = [
            Item::Edit {
                index: 0,
                x: 7.0,
                y: 20.0,
                w: 300.0,
            },
            Item::Edit {
                index: 5,
                x: 110.0,
                y: 160.0,
                w: 98.0,
            },
            Item::Edit {
                index: 4,
                x: 7.0,
                y: 160.0,
                w: 98.0,
            },
        ];
        let get = |cursor, focus, keyboard, virtual_pointer| {
            edit_tooltip(
                &atlas,
                &TooltipEditor,
                &items,
                cursor,
                focus,
                keyboard,
                virtual_pointer,
            )
        };
        let (lines, rect, positioner) = get((20.0, 165.0), None, false, false).unwrap();
        assert_eq!(rect, [7.0, 160.0, 98.0, 20.0]);
        assert_eq!(positioner, ui::WidgetTooltipPositioner::Menu);
        assert!(lines.len() > 1);
        assert!(
            lines
                .iter()
                .all(|line| atlas.font.width_text(line) <= 170.0)
        );
        assert_eq!(
            lines.iter().map(Text::plain).collect::<Vec<_>>().join(" "),
            "A long explanation of the selection priority that must wrap without losing any of its words."
        );
        assert_eq!(
            get((0.0, 0.0), Some(4), true, false).unwrap().2,
            ui::WidgetTooltipPositioner::BelowOrAbove
        );
        assert!(get((0.0, 0.0), Some(4), false, false).is_none());
        // A real hover uses the menu positioner, even when the field has keyboard focus.
        assert_eq!(
            get((20.0, 165.0), Some(4), true, false).unwrap().2,
            ui::WidgetTooltipPositioner::Menu
        );
        // Virtual pointer navigation can leave a hidden pointer inside the field's rect.
        assert_eq!(
            get((56.0, 170.0), Some(4), true, true).unwrap().2,
            ui::WidgetTooltipPositioner::BelowOrAbove
        );
        assert!(get((56.0, 170.0), None, true, true).is_none());
        assert!(get((20.0, 25.0), Some(0), true, false).is_none());
        assert!(get((105.0, 180.0), None, false, false).is_none());
        // A keyboard-focused field overrides a different field's real hover.
        let (focused_lines, focused_rect, focused_pos) =
            get((120.0, 165.0), Some(4), true, false).unwrap();
        assert_eq!(
            focused_lines.iter().map(Text::plain).collect::<Vec<_>>(),
            lines.iter().map(Text::plain).collect::<Vec<_>>()
        );
        assert_eq!(focused_rect, rect);
        assert_eq!(focused_pos, ui::WidgetTooltipPositioner::BelowOrAbove);
    }

    #[test]
    fn name_characters_follow_screen_is_valid_character_for_name() {
        assert!(valid_character_for_name("", 'a', 0));
        assert!(valid_character_for_name("a", '_', 1));
        assert!(!valid_character_for_name("a", 'A', 1));
        assert!(!valid_character_for_name("a", ' ', 1));
        // One colon, not after a slash.
        assert!(valid_character_for_name("ns", ':', 2));
        assert!(!valid_character_for_name("ns:x", ':', 4));
        assert!(!valid_character_for_name("a/b", ':', 3));
        assert!(valid_character_for_name("a/b", ':', 1));
        // A slash only after the colon.
        assert!(valid_character_for_name("ns:a", '/', 4));
        assert!(!valid_character_for_name("ns:a", '/', 1));
        assert!(valid_character_for_name("a", '/', 1));
    }

    #[test]
    fn cycling_wraps_and_steps_from_minus_one_off_the_list() {
        assert_eq!(cycle(&[1, 2, 3], 3, 1), 1);
        assert_eq!(cycle(&[1, 2, 3], 1, -1), 3);
        assert_eq!(cycle(&[1, 2, 3], 9, 1), 1);
        assert_eq!(cycle(&[1, 2, 3], 9, -1), 2);
    }
}
