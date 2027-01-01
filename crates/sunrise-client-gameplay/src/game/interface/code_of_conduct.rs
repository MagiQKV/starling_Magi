//! A server's Code of Conduct bound to the game (`ClientConfigurationPacketListenerImpl.
//! handleCodeOfConduct` and `CodeOfConductScreen`): the text in a scroll area,
//! the "do not notify again" box, Acknowledge and Disconnect, and the server
//! list entry that keeps the accepted text. The server waits in configuration
//! until the answer, so the connection stays open while the screen shows.
use super::{Screen, server_packs::saves};
use sunrise_client::{
    dialog_screen::BOX,
    font::Font,
    hud::{HudBatch, rgba},
    multiplayer, ui,
};
use sunrise_core::random::java_string_hash;
use sunrise_game_data::{Result, text::Text};
use sunrise_protocol::servers;

/// The text's line height.
const LINE: f32 = 9.0;
/// The footer's button: `Button.DEFAULT_WIDTH` and the row's spacing of 8.
const BUTTON: (f32, f32) = (150.0, 20.0);
const GAP: f32 = 8.0;
/// The text box's cell padding (`s.padding(12)`) and the text's padding inside it.
const MARGIN: f32 = 12.0;
const PAD: f32 = 4.0;
/// Narrowest column: the two buttons and their gap.
const COLUMN: f32 = 2.0 * BUTTON.0 + GAP;

/// An open `CodeOfConductScreen`.
pub(in crate::game) struct Prompt {
    text: String,
    /// `text.hashCode()`: what the server list keeps once it is accepted.
    hash: i32,
    /// `stopShowing`: the box is ticked.
    stop_showing: bool,
    scroll: ui::Scroll,
}

/// Where the screen's parts go (`WarningScreen`: title, the text box with 12 px
/// around it, the checkbox, then the buttons, 8 px apart): the title and the
/// wrapped text in its box (`area`: x, y, w, h), then the check and the
/// two buttons.
struct Layout {
    title: (Text, f32, f32),
    lines: Vec<Text>,
    area: [f32; 4],
    /// The text's full height with its padding: more than the area's scrolls.
    content: f32,
    check: [f32; 4],
    label: Text,
    buttons: [[f32; 4]; 2],
}

impl Prompt {
    fn layout(&self, font: &Font, (w, h): (f32, f32)) -> Layout {
        let title = Text::translate("multiplayer.codeOfConduct.title", &[]).bold();
        let label = Text::translate("multiplayer.codeOfConduct.check", &[]);
        // `FittingMultiLineTextWidget`: `width - 100` wide, `height - 100` at
        // most, the text 4 px inside.
        let col = (w - 100.0).max(COLUMN);
        let lines: Vec<Text> = font
            .split_lines(&Text::literal(self.text.as_str()), col - 2.0 * PAD)
            .into_iter()
            .map(|(line, _)| line)
            .collect();
        let content = LINE * lines.len() as f32 + 2.0 * PAD;
        let box_h = content.min((h - 100.0).max(LINE + 2.0 * PAD));
        let fixed = LINE + GAP + MARGIN + MARGIN + GAP + BOX + GAP + BUTTON.1;
        let total = fixed + box_h;
        let ly = ((h - total) / 2.0).trunc();
        let cell = |cw: f32| ((w - cw) / 2.0).trunc();
        let area_y = ly + LINE + GAP + MARGIN;
        let check_y = area_y + box_h + MARGIN + GAP;
        let check_w = BOX + 4.0 + font.width_text(&label);
        let button_y = check_y + BOX + GAP;
        let bx = cell(COLUMN);
        Layout {
            title: (title.clone(), cell(font.width_text(&title)), ly),
            lines,
            area: [cell(col), area_y, col, box_h],
            content,
            check: [cell(check_w), check_y, check_w, BOX],
            label,
            buttons: [
                [bx, button_y, BUTTON.0, BUTTON.1],
                [bx + BUTTON.0 + GAP, button_y, BUTTON.0, BUTTON.1],
            ],
        }
    }
}

impl crate::game::ClientGame<'_> {
    /// The server list entry of the joined address, if it has one, shown or
    /// hidden (`ServerList.get`).
    fn accepted_code_of_conduct(&self) -> Option<i32> {
        let address = self.client.server_packs.0.address.as_deref()?;
        let (shown, hidden) = servers::load_all(&multiplayer::servers_file(&saves()));
        shown
            .into_iter()
            .chain(hidden)
            .find(|s| s.ip == address)
            .map(|s| s.accepted_code_of_conduct)
    }

    /// `ServerList.saveSingleServer`: the joined address's entry keeps `accepted`.
    fn store_code_of_conduct(&self, accepted: i32) {
        let Some(address) = &self.client.server_packs.0.address else {
            return;
        };
        let file = multiplayer::servers_file(&saves());
        let _guard = servers::lock();
        let (mut list, mut hidden) = servers::load_all(&file);
        let mut found = false;
        for entry in list.iter_mut().filter(|s| &s.ip == address) {
            entry.accepted_code_of_conduct = accepted;
            found = true;
        }
        // Not among the shown entries: the hidden ones (a Direct Connection's).
        if !found {
            for entry in hidden.iter_mut().filter(|s| &s.ip == address) {
                entry.accepted_code_of_conduct = accepted;
                found = true;
            }
        }
        if found && let Err(e) = servers::save_all(&file, &list, &hidden) {
            log::warn!("Sunrise: could not save {}: {e}", file.display());
        }
    }

    /// `handleCodeOfConduct`: text accepted before for this server is
    /// accepted at once; otherwise the screen opens over the connecting one.
    pub(in crate::game::client_side) fn handle_code_of_conduct(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        text: String,
    ) {
        let Some(r) = &self.client.remote else {
            return;
        };
        let hash = java_string_hash(text.encode_utf16());
        if self.accepted_code_of_conduct() == Some(hash) {
            r.session.accept_code_of_conduct();
            return;
        }
        self.open_screen_overlay(lp, "code_of_conduct", |game, lp| {
            game.capture(lp, false);
            game.client.code_of_conduct = Some(Prompt {
                text,
                hash,
                stop_showing: false,
                scroll: ui::Scroll::default(),
            });
        });
    }

    /// `CodeOfConductScreen.onResult`: accepting tells the server, declining
    /// ends the connection. The entry keeps the text only when it was
    /// accepted with the box ticked, else the stored text is cleared.
    fn answer_code_of_conduct(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        accepted: bool,
    ) -> Result<()> {
        let Some(prompt) = self.client.code_of_conduct.take() else {
            return Ok(());
        };
        if accepted {
            self.refresh_screen_widgets(lp);
            if let Some(r) = &self.client.remote {
                r.session.accept_code_of_conduct();
            }
            if lp.common.pl.player.is_some() && self.client.screen == Screen::Playing {
                self.capture(lp, true);
            }
        }
        let kept = if accepted && prompt.stop_showing {
            prompt.hash
        } else {
            0
        };
        self.store_code_of_conduct(kept);
        if accepted {
            return Ok(());
        }
        let reason = Text::translate("multiplayer.disconnect.code_of_conduct", &[]);
        self.leave_server(lp, Some(reason))
    }

    pub(in crate::game::client_side) fn draw_code_of_conduct(
        &self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
    ) {
        let Some(prompt) = &self.client.code_of_conduct else {
            return;
        };
        sunrise_client::widgets::cover_frame();
        // CodeOfConductScreen: WarningScreen's narration, the title and the
        // text on the next line.
        sunrise_client::widgets::begin_screen(|| {
            let title = super::screen_info::tr("multiplayer.codeOfConduct.title", &[]);
            sunrise_client::widgets::ScreenInfo::new(
                "code_of_conduct",
                format!("{title}\n{}", prompt.text),
            )
        });
        let atlas = &self.client.gui.atlas;
        let (w, h) = (batch.width, batch.height);
        if lp.common.pl.player.is_none() {
            // In place of the connecting screen, on its background.
            batch.fill_target(atlas, rgba(20, 20, 20, 255));
        }
        ui::menu_background_full(batch, atlas, w, h, lp.common.pl.player.is_some());
        let layout = prompt.layout(&atlas.font, (w, h));
        let cursor = self.client.cursor;
        let [ax, ay, aw, ah] = layout.area;
        let offset = prompt
            .scroll
            .amount
            .clamp(0.0, (layout.content - ah).max(0.0));

        let (title, tx, ty) = &layout.title;
        batch.text_styled(atlas, title, *tx, *ty, u32::MAX, true);
        ui::nine_slice(batch, atlas, "widget/text_field", ax, ay, aw, ah, u32::MAX);
        let start = batch.vertices.len();
        for (i, line) in layout.lines.iter().enumerate() {
            let y = ay + PAD + i as f32 * LINE - offset;
            batch.text_styled(atlas, line, ax + PAD, y, u32::MAX, true);
        }
        batch.clip_since(start, ax + 1.0, ay + 1.0, ax + aw - 1.0, ay + ah - 1.0);
        if layout.content > ah {
            // AbstractTextAreaWidget.scrollBarX: the box's right edge.
            ui::scrollbar(batch, atlas, ax + aw, ay, ay + ah, layout.content, offset);
        }

        let [x, y, cw, ch] = layout.check;
        let hover = ui::hovered(cursor, x, y, cw, ch);
        match sunrise_client::widgets::with_native_action(0, || {
            sunrise_client::widgets::resolve_engine_widget(
                sunrise_client::widgets::EngineWidgetInput {
                    bucket: sunrise_client::widgets::WidgetBucket::Checkbox,
                    rect: layout.check,
                    label: Some(&layout.label),
                    explicit_key: None,
                    active: true,
                    hovered: hover,
                    focused: false,
                    tab_order_group: 0,
                },
            )
        }) {
            sunrise_client::widgets::ResolvedEngineWidget::Skip => {}
            sunrise_client::widgets::ResolvedEngineWidget::Unchanged => {
                sunrise_client::widgets::record(&layout.label.plain(), layout.check, true);
                sunrise_client::widgets::narratable(|| {
                    sunrise_client::widgets::Narratable::new(
                        sunrise_client::widgets::What::Checkbox {
                            message: layout.label.plain(),
                            selected: prompt.stop_showing,
                            active: true,
                        },
                        [x, y, cw, ch],
                    )
                    .hovered(hover)
                });
                let sprite = match (prompt.stop_showing, hover) {
                    (true, true) => "widget/checkbox_selected_highlighted",
                    (true, false) => "widget/checkbox_selected",
                    (false, true) => "widget/checkbox_highlighted",
                    (false, false) => "widget/checkbox",
                };
                batch.sprite_scaled(atlas, sprite, x, y, BOX, BOX, u32::MAX);
                batch.text_styled(
                    atlas,
                    &layout.label,
                    x + BOX + 4.0,
                    y + 4.0,
                    rgba(224, 224, 224, 255),
                    true,
                );
            }
            sunrise_client::widgets::ResolvedEngineWidget::Draw(props) => {
                let [rx, ry, rw, rh] = props.rect;
                let draw_label = props.message.as_ref().unwrap_or(&layout.label);
                let draw_plain = draw_label.plain();
                let props_active = props.active;
                let props_hovered = props.hovered;
                let tab_order_group = props.tab_order_group;
                let tooltip_hint = props.tooltip_narration.clone();
                sunrise_client::widgets::record(&draw_plain, [rx, ry, rw, rh], props_active);
                sunrise_client::widgets::narratable(|| {
                    let mut n = sunrise_client::widgets::Narratable::new(
                        sunrise_client::widgets::What::Checkbox {
                            message: draw_plain.clone(),
                            selected: prompt.stop_showing,
                            active: props_active,
                        },
                        [rx, ry, rw, rh],
                    );
                    sunrise_client::widgets::apply_narration_overrides(
                        &mut n,
                        [rx, ry, rw, rh],
                        props_active,
                        props_hovered,
                        Some(&draw_plain),
                        tab_order_group,
                        tooltip_hint,
                    );
                    n
                });
                let lit = props
                    .override_render_highlighted_sprite
                    .unwrap_or(props_active && props_hovered);
                let sprite = match (prompt.stop_showing, lit) {
                    (true, true) => "widget/checkbox_selected_highlighted",
                    (true, false) => "widget/checkbox_selected",
                    (false, true) => "widget/checkbox_highlighted",
                    (false, false) => "widget/checkbox",
                };
                let tint = sunrise_client::widgets::white_abgr_alpha(props.alpha);
                let text_color = sunrise_client::widgets::scale_abgr_alpha(
                    props
                        .label_text_color
                        .map(sunrise_client::hud_layout::abgr)
                        .unwrap_or_else(|| rgba(224, 224, 224, 255)),
                    props.alpha,
                );
                batch.sprite_scaled(atlas, sprite, rx, ry, BOX, BOX, tint);
                batch.text_styled(
                    atlas,
                    draw_label,
                    rx + BOX + 4.0,
                    ry + 4.0,
                    text_color,
                    true,
                );
            }
        }

        let labels = [
            Text::translate("gui.acknowledge", &[]),
            Text::translate("menu.disconnect", &[]),
        ];
        for (i, ([x, y, bw, bh], label)) in layout.buttons.into_iter().zip(&labels).enumerate() {
            let hover = ui::hovered(cursor, x, y, bw, bh);
            sunrise_client::widgets::with_native_action((i + 1) as u64, || {
                ui::button(batch, atlas, x, y, bw, bh, label, true, hover);
            });
        }
        self.draw_overlay_mounted_widgets(lp, batch, "code_of_conduct");
    }

    pub(in crate::game) fn code_of_conduct_press_child(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        tag: u64,
    ) -> Result<bool> {
        match tag {
            0 => {
                let Some(prompt) = self.client.code_of_conduct.as_mut() else {
                    return Ok(false);
                };
                prompt.stop_showing = !prompt.stop_showing;
                self.play_audio_button_click(lp);
                Ok(true)
            }
            1 | 2 => {
                if self.client.code_of_conduct.is_none() {
                    return Ok(false);
                }
                self.play_audio_button_click(lp);
                self.answer_code_of_conduct(lp, tag == 1)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// A left click: the box toggles, a button answers.
    pub(in crate::game::client_side) fn code_of_conduct_click(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> Result<bool> {
        let size = self.gui_size();
        let cursor = self.client.cursor;
        let Some(prompt) = self.client.code_of_conduct.as_mut() else {
            return Ok(false);
        };
        let layout = prompt.layout(&self.client.gui.atlas.font, size);
        let [x, y, w, h] = layout.check;
        let toggled = ui::hovered(cursor, x, y, w, h);
        if toggled {
            prompt.stop_showing = !prompt.stop_showing;
        }
        let answer = layout
            .buttons
            .iter()
            .position(|&[x, y, w, h]| ui::hovered(cursor, x, y, w, h))
            .map(|i| i == 0);
        if !toggled && answer.is_none() {
            return Ok(false);
        }
        self.play_audio_button_click(lp);
        if let Some(accepted) = answer {
            self.answer_code_of_conduct(lp, accepted)?;
        }
        Ok(true)
    }

    /// The mouse wheel over the screen: the text scrolls 10 a step.
    pub(in crate::game::client_side) fn code_of_conduct_scroll(&mut self, delta: f32) -> bool {
        let size = self.gui_size();
        let Some(prompt) = self.client.code_of_conduct.as_mut() else {
            return false;
        };
        let layout = prompt.layout(&self.client.gui.atlas.font, size);
        let [_, ay, _, ah] = layout.area;
        if !(ay..ay + ah).contains(&self.client.cursor.1) {
            return false;
        }
        prompt
            .scroll
            .wheel(delta, 10.0, ay, ay + ah, layout.content);
        true
    }
}
