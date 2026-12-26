//! A frame's render continuation. Each stage releases OptionsUi before a host hook runs.
use super::*;
use crate::screen_draw::Draw;
#[path = "draw/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;

pub(super) enum FrameDraw {
    Error,
    Calibration(crate::hdr_calibration::Layout),
    Shell(Page),
    Mods,
    Packs,
    Standard(std::sync::Arc<OptionsLayout>),
    Tooltip(Option<(Vec<Text>, [f32; 4], ui::WidgetTooltipPositioner)>),
    Draws(Vec<Draw>, Option<usize>),
    Complete,
}
impl OptionsUi {
    /// Discard a cancelled frame, including the hosted shell's prepared view.
    pub fn discard_draw(&mut self) {
        if let Some(FrameDraw::Shell(page)) = self.frame_draw.take() {
            let hosted: &mut dyn shell::Hosted = match page {
                page if Self::sunrise_tab(page).is_some() => &mut self.sunrise,
                page if Self::shader_page(page).is_some() => &mut self.shader,
                Page::PackOptions => &mut self.pack_options,
                _ => unreachable!("prepared shell page"),
            };
            hosted.discard_draw();
        }
    }
    /// Paint the background and prepare this frame exactly once. No borrow survives this call.
    pub fn draw_background(
        &mut self,
        s: &Settings,
        output: crate::gfx::EffectiveOutput,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
    ) {
        if crate::widgets::is_collecting_widgets() {
            return;
        }
        self.discard_draw();
        self.output = output;
        let (w, h) = (batch.width, batch.height);
        let page = self.page();
        if self.resource_error.is_some() {
            ui::menu_background(batch, atlas, 0.0, 0.0, w, h, self.in_world);
            self.frame_draw = Some(FrameDraw::Error);
            return;
        }
        crate::widgets::begin_screen(|| {
            crate::widgets::ScreenInfo::new(
                format!("options/{page:?}"),
                tr(Self::title(page)).plain(),
            )
        });
        let waiting = self.waiting();
        let in_world = self.in_world;
        let frame = if page == Page::HdrCalibration
            && let Some(calibration) = self.calibration.as_ref()
        {
            FrameDraw::Calibration(calibration.draw_background(batch, atlas))
        } else if let Some(shell) = self.shell_mut() {
            shell.draw_background(s, batch, atlas, in_world, waiting);
            self.size = (w, h);
            FrameDraw::Shell(page)
        } else if matches!(page, Page::Mods | Page::Packs) {
            ui::menu_background(batch, atlas, 0.0, 0.0, w, h, in_world);
            match page {
                Page::Mods => FrameDraw::Mods,
                Page::Packs => FrameDraw::Packs,
                _ => unreachable!(),
            }
        } else {
            let layout = self.built_layout(s, w, h);
            let (_, top, bottom, _) = layout.parts();
            self.size = (w, h);
            ui::menu_background(batch, atlas, 0.0, 0.0, w, h, in_world);
            if bottom > top {
                ui::list_background(batch, atlas, top, bottom, in_world);
            }
            FrameDraw::Standard(layout)
        };
        self.frame_draw = Some(frame);
    }
    /// Paint contents only; retain existing tooltip data for the final stage.
    pub fn draw_contents(
        &mut self,
        s: &Settings,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        cursor: (f32, f32),
    ) {
        if crate::widgets::is_collecting_widgets() {
            let (w, h) = (batch.width, batch.height);
            let page = self.page();
            let in_world = self.in_world;
            if self.resource_error.is_some() {
                self.draw_resource_error(batch, atlas, cursor);
            } else if page == Page::HdrCalibration
                && let Some(calibration) = self.calibration.as_ref()
            {
                let layout = calibration.draw_background(batch, atlas);
                calibration.draw_contents(batch, atlas, cursor, layout);
            } else if let Some(shell) = self.shell() {
                shell.collect_widgets(s, batch, atlas, cursor);
            } else if matches!(page, Page::Mods | Page::Packs) {
                let (iw, ih) = (w as i32, h as i32);
                let blink = self.pack_focus.elapsed().as_millis() as u64;
                let m = crate::screen_draw::Measure(&atlas.font);
                let mouse = (cursor.0.floor() as i32, cursor.1.floor() as i32);
                let draws = if page == Page::Mods {
                    if let Some(screen) = self
                        .mods_screen
                        .as_ref()
                        .filter(|p| p.width == iw && p.height == ih)
                    {
                        screen.draw(&m, mouse, blink, crate::hud_overlays::now_ms())
                    } else {
                        let screen = crate::mods_screen::ModsScreen::new(iw, ih, in_world, &s.mods);
                        screen.draw(&m, mouse, blink, crate::hud_overlays::now_ms())
                    }
                } else if let Some(screen) = self
                    .pack_screen
                    .as_ref()
                    .filter(|p| p.width == iw && p.height == ih)
                {
                    screen.draw(&m, mouse, blink, crate::hud_overlays::now_ms())
                } else {
                    let title = if self.data_pack_dir.is_some() {
                        "dataPack.title"
                    } else {
                        "resourcePack.title"
                    };
                    let mut screen = crate::pack_screen::PackScreen::new(
                        &m,
                        crate::text::Text::translate(title, &[]),
                        iw,
                        ih,
                        in_world,
                        self.pack_infos.clone(),
                        &self.pack_selection,
                    );
                    if self.data_pack_dir.is_none() {
                        screen.with_options = self
                            .pack_configs
                            .iter()
                            .filter(|(_, c)| !c.entries().is_empty())
                            .map(|(id, _)| id.clone())
                            .collect();
                    }
                    screen.draw(&m, mouse, blink, crate::hud_overlays::now_ms())
                };
                let _ = crate::screen_draw::paint(batch, atlas, &draws);
            } else {
                let layout = self.built_layout(s, w, h);
                let _ = self.draw_standard_contents(s, batch, atlas, cursor, &layout);
            }
            return;
        }
        let frame = self
            .frame_draw
            .take()
            .expect("options background before contents");
        let next = match frame {
            FrameDraw::Error => {
                self.draw_resource_error(batch, atlas, cursor);
                FrameDraw::Complete
            }
            FrameDraw::Calibration(layout) => {
                self.calibration
                    .as_ref()
                    .expect("calibration remains open")
                    .draw_contents(batch, atlas, cursor, layout);
                FrameDraw::Complete
            }
            FrameDraw::Shell(_) => {
                self.shell_mut()
                    .expect("shell remains open")
                    .draw_contents(batch, atlas, cursor);
                FrameDraw::Complete
            }
            kind @ (FrameDraw::Mods | FrameDraw::Packs) => {
                let size = (batch.width, batch.height);
                let blink = self.pack_focus.elapsed().as_millis() as u64;
                let m = crate::screen_draw::Measure(&atlas.font);
                let mouse = (cursor.0.floor() as i32, cursor.1.floor() as i32);
                let draws = if matches!(kind, FrameDraw::Mods) {
                    let screen = self.mods_page(s, atlas, size);
                    let mut draws = screen.draw(&m, mouse, blink, crate::hud_overlays::now_ms());
                    screen.bind_icons(&mut draws, atlas, &mut batch.patches);
                    draws
                } else {
                    let screen = self.packs(atlas, size);
                    let mut draws = screen.draw(&m, mouse, blink, crate::hud_overlays::now_ms());
                    screen.bind_icons(&mut draws, atlas, &mut batch.patches);
                    draws
                };
                let tooltip = crate::screen_draw::paint(batch, atlas, &draws);
                FrameDraw::Draws(draws, tooltip)
            }
            FrameDraw::Standard(layout) => {
                self.draw_standard_contents(s, batch, atlas, cursor, &layout)
            }
            _ => panic!("options contents drawn exactly once"),
        };
        self.frame_draw = Some(next);
    }
    /// Paint deferred overlays and consume this frame's continuation.
    pub fn draw_overlays(&mut self, batch: &mut HudBatch, atlas: &HudAtlas, cursor: (f32, f32)) {
        if crate::widgets::is_collecting_widgets() {
            return;
        }
        match self
            .frame_draw
            .take()
            .expect("options contents before overlays")
        {
            FrameDraw::Complete => {}
            FrameDraw::Tooltip(Some((lines, rect, positioner))) => {
                ui::tooltip_widget_styled(batch, atlas, &lines, None, positioner, cursor, rect);
            }
            FrameDraw::Tooltip(None) => {}
            FrameDraw::Draws(draws, tooltip) => {
                crate::screen_draw::paint_tooltip(batch, atlas, &draws, tooltip)
            }
            _ => panic!("options overlays follow contents"),
        }
    }
    #[cfg(test)]
    pub(super) fn draw_test_frame(
        &mut self,
        s: &Settings,
        output: crate::gfx::EffectiveOutput,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        cursor: (f32, f32),
        phases: &mut dyn FnMut(crate::screen_draw::RenderPhase, &mut HudBatch),
    ) {
        self.draw_background(s, output, batch, atlas);
        phases(crate::screen_draw::RenderPhase::Background, batch);
        self.draw_contents(s, batch, atlas, cursor);
        phases(crate::screen_draw::RenderPhase::Foreground, batch);
        self.draw_overlays(batch, atlas, cursor);
    }
    fn draw_resource_error(&self, batch: &mut HudBatch, atlas: &HudAtlas, cursor: (f32, f32)) {
        let error = self
            .resource_error
            .as_ref()
            .expect("resource error remains open");
        let (w, h) = (batch.width, batch.height);
        let title = tr("resourcePack.load_fail");
        // An alert: its title and its message.
        crate::widgets::begin_screen(|| {
            crate::widgets::ScreenInfo::new(
                "options/resource_error",
                crate::widgets::join_for_narration(&[&title.plain(), error]),
            )
        });
        batch.text_styled(
            atlas,
            &title,
            ((w - atlas.font.width_text(&title)) / 2.0).floor(),
            30.0,
            u32::MAX,
            true,
        );
        let lines = atlas.font.split(&Text::literal(error), (w - 50.0).max(1.0));
        let limit = ((h - 110.0) / 9.0).max(1.0) as usize;
        for (i, line) in lines.iter().take(limit).enumerate() {
            batch.text_styled(
                atlas,
                line,
                ((w - atlas.font.width_text(line)) / 2.0).floor(),
                60.0 + i as f32 * 9.0,
                u32::MAX,
                true,
            );
        }
        ui::button(
            batch,
            atlas,
            w / 2.0 - 100.0,
            h - 28.0,
            200.0,
            20.0,
            &tr("gui.done"),
            true,
            ui::hovered(cursor, w / 2.0 - 100.0, h - 28.0, 200.0, 20.0),
        );
    }
    fn draw_standard_contents(
        &mut self,
        s: &Settings,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        cursor: (f32, f32),
        layout: &OptionsLayout,
    ) -> FrameDraw {
        let (w, h) = (batch.width, batch.height);
        let page = self.page();
        let in_world = self.in_world;
        let (widgets, top, bottom, content) = layout.parts();
        let list = bottom > top;
        let visible = |wd: &Widget| !wd.list || (wd.y < bottom && wd.y + wd.h > top);
        // The list's narration: the language list is an ObjectSelectionList,
        // the others ContainerObjectSelectionLists whose rows' widgets are
        // recorded as they are drawn.
        let list_key = crate::widgets::key_of(&format!("options/{page:?}/list"));
        let framebuffer = [(w * batch.scale) as i32, (h * batch.scale) as i32];
        if list {
            self.narrate_list(widgets, list_key, (top, bottom), w, cursor);
        }
        let mut tooltip: Option<(Vec<Text>, [f32; 4], ui::WidgetTooltipPositioner, bool)> = None;
        for (wd_idx, wd) in widgets.iter().enumerate() {
            if !visible(wd) {
                continue;
            }
            let is_focused = self
                .focus
                .as_ref()
                .is_some_and(|fid| matches_focus(fid, wd_idx, wd));
            let start = batch.vertices.len();
            let pointer_over = ui::hovered(cursor, wd.x, wd.y, wd.w, wd.h)
                && (!wd.list || cursor.1 >= top && cursor.1 < bottom);
            let hover = pointer_over || is_focused;
            let tip_overridden = match &wd.kind {
                WKind::Button { label, .. } => {
                    crate::widgets::active_tooltip_overridden(&crate::widgets::EngineWidgetKey {
                        key: crate::widgets::stable_key_from_text(label),
                        bucket: crate::widgets::WidgetBucket::Button,
                        occurrence: 0,
                    })
                }
                WKind::Slider { label, .. } => {
                    crate::widgets::active_tooltip_overridden(&crate::widgets::EngineWidgetKey {
                        key: crate::widgets::stable_key_from_text(label),
                        bucket: crate::widgets::WidgetBucket::Slider,
                        occurrence: 0,
                    })
                }
                _ => false,
            };
            if let Some(positioner) =
                ui::widget_tooltip_display(pointer_over, is_focused, self.focus_from_keyboard)
                && !tip_overridden
                && (is_focused || tooltip.as_ref().is_none_or(|t| !t.3))
                && let Some(tip) = tooltip_text(s, wd)
            {
                let lines = match &wd.kind {
                    // The duplicate keybinds tooltip keeps its own lines.
                    WKind::Button {
                        act: Act::Key(_), ..
                    } => tip
                        .plain()
                        .split('\n')
                        .map(|l| Text::literal(l.to_owned()))
                        .collect::<Vec<_>>(),
                    _ => atlas.font.split(&tip, 170.0),
                };
                tooltip = Some((lines, [wd.x, wd.y, wd.w, wd.h], positioner, is_focused));
            }
            match &wd.kind {
                WKind::Button {
                    label,
                    active,
                    icon,
                    act,
                } => {
                    match icon.as_deref().filter(|i| atlas.sprites.contains_key(*i)) {
                        Some(icon) => {
                            ui::sprite_sized(batch, atlas, icon, wd.x, wd.y, wd.w, wd.h, u32::MAX)
                        }
                        None => ui::focused_button_padded(
                            batch,
                            atlas,
                            [wd.x, wd.y, wd.w, wd.h],
                            label,
                            *active,
                            pointer_over,
                            is_focused,
                            if matches!(act, Act::SelectSkin(Some(_))) {
                                16.0
                            } else {
                                0.0
                            },
                        ),
                    }
                    if let Act::SelectSkin(Some(file)) = act {
                        let mut thumbs = self.skin.thumbnails.borrow_mut();
                        let face = thumbs.entry(file.clone()).or_insert_with(|| {
                            let dir = crate::logging::player_dir().join(crate::own_skin::DIR);
                            crate::own_skin::thumbnail(&dir, file)
                        });
                        if let Some(face) = face {
                            for layer in face {
                                for (i, &color) in layer.iter().enumerate() {
                                    if color >> 24 != 0 {
                                        batch.fill(
                                            atlas,
                                            wd.x + 4.0 + (i % 8) as f32 * 1.5,
                                            wd.y + 4.0 + (i / 8) as f32 * 1.5,
                                            1.5,
                                            1.5,
                                            color,
                                        );
                                    }
                                }
                            }
                        }
                    }
                    crate::widgets::last_narratable(|n| {
                        narrate_widget(n, s, wd, hover, list_key, framebuffer);
                    });
                }
                WKind::Slider { label, value, opt } => {
                    let dragging = self.dragging == Some(*opt);
                    let shown = self.slider_shown(*opt, *value);
                    ui::slider_ext(
                        batch,
                        atlas,
                        wd.x,
                        wd.y,
                        wd.w,
                        label,
                        shown,
                        hover || dragging,
                        is_focused,
                        self.can_change_value && is_focused,
                        true,
                        dragging,
                    );
                    crate::widgets::last_narratable(|n| {
                        narrate_widget(n, s, wd, hover, list_key, framebuffer);
                    });
                }
                WKind::Text {
                    text,
                    color,
                    centered,
                } => {
                    if text.is_empty() {
                        batch.fill(atlas, wd.x, wd.y, wd.w, wd.h, *color);
                    } else if *centered {
                        let tw = atlas.font.width_text(text);
                        // A list's header row (OptionsList.HeaderEntry,
                        // KeyBindsList.CategoryEntry): a FocusableTextWidget
                        // narrating its text, 4 pixels of padding round it.
                        if wd.list && *color == u32::MAX {
                            crate::widgets::narratable(|| {
                                let x = wd.x + ((wd.w - tw) / 2.0).floor();
                                crate::widgets::Narratable::text(
                                    text.plain(),
                                    [x - 4.0, wd.y - 4.0, tw + 8.0, 17.0],
                                )
                                .key(crate::widgets::key_of(&(list_key, wd.row)))
                                .child_of(list_key, wd.row)
                            });
                        }
                        batch.text_styled(
                            atlas,
                            text,
                            wd.x + ((wd.w - tw) / 2.0).floor(),
                            wd.y,
                            *color,
                            true,
                        );
                    } else {
                        batch.text_styled(atlas, text, wd.x, wd.y, *color, true);
                    }
                }
                WKind::LanguageRow {
                    label, selected, ..
                } => {
                    let rect = [wd.x, wd.y, wd.w, wd.h];
                    crate::widgets::record_as(
                        &label.plain(),
                        rect,
                        true,
                        crate::widgets::Kind::Row,
                    );
                    crate::widgets::target_as(rect, crate::widgets::Kind::Row);
                    if *selected || is_focused {
                        batch.fill(atlas, wd.x, wd.y, wd.w, wd.h, u32::MAX);
                        batch.fill(
                            atlas,
                            wd.x + 1.0,
                            wd.y + 1.0,
                            wd.w - 2.0,
                            wd.h - 2.0,
                            rgba(0, 0, 0, 255),
                        );
                    }
                    let tw = atlas.font.width_text(label);
                    batch.text_styled(
                        atlas,
                        label,
                        wd.x + ((wd.w - tw) / 2.0).floor(),
                        wd.y + 2.0 + 7.0 - 4.0,
                        u32::MAX,
                        true,
                    );
                }
            }
            if wd.list && (wd.y < top || wd.y + wd.h > bottom) {
                batch.clip_since(start, 0.0, top, w, bottom);
            }
        }
        if list {
            ui::separators(batch, atlas, top, bottom, in_world);
            let sx = self.scrollbar_x(w);
            ui::scrollbar(batch, atlas, sx, top, bottom, content, self.scroll);
        }
        if let Some(started) = self.wardrobe_sync_started
            && let Some((left, preview, list)) = self.wardrobe_columns(w)
        {
            let width = list.min(120.0);
            let x = left + preview + 12.0 + (list - width) * 0.5;
            let y = (top + bottom) * 0.5 + 9.0;
            let segment = width * 0.24;
            let phase = started.elapsed().as_secs_f32().rem_euclid(1.6) / 0.8;
            let position = 1.0 - (phase - 1.0).abs();
            batch.fill(atlas, x, y, width, 3.0, 0xFF55_5555);
            batch.fill(
                atlas,
                x + position * (width - segment),
                y,
                segment,
                3.0,
                u32::MAX,
            );
        }
        if let Some([left, top, right, bottom]) = self.wardrobe_preview_rect(w, h) {
            batch.fill(atlas, left, top, right - left, bottom - top, 0xFF55_5555);
            batch.fill(
                atlas,
                left + 1.0,
                top + 1.0,
                right - left - 2.0,
                bottom - top - 2.0,
                0xFF16_1616,
            );
        }
        if self.page() == Page::Language {
            let mut search = self.language_search.clone();
            if self.focus == Some(FocusId::Search) {
                search.focused = true;
            }
            search.draw(batch, atlas, None);
            // LanguageSelectScreen's header search box (no message), added
            // before the list.
            crate::widgets::last_narratable(|n| n.order = -1);
            if search.value.is_empty() && !search.focused {
                batch.text_styled(
                    atlas,
                    &tr("gui.language.search").with_color(text::GRAY).italic(),
                    search.text_x(),
                    search.text_y(),
                    u32::MAX,
                    true,
                );
            }
            if !crate::widgets::is_collecting_widgets() {
                self.language_search = search;
            }
        }
        if matches!(self.page(), Page::Video | Page::Controls | Page::KeyBinds) {
            let mut search = self.settings_search.clone();
            if self.focus == Some(FocusId::Search) {
                search.focused = true;
            }
            search.draw(batch, atlas, None);
            let hint = "sunrise.options.search";
            // Sunrise's search box sits in the header, before the list.
            crate::widgets::last_narratable(|n| {
                n.order = -1;
                if let crate::widgets::What::EditBox { message, .. } = &mut n.what {
                    *message = tr(hint).plain();
                }
            });
            if search.value.is_empty() && !search.focused {
                batch.text_styled(
                    atlas,
                    &tr(hint).with_color(text::GRAY).italic(),
                    search.text_x(),
                    search.text_y(),
                    u32::MAX,
                    true,
                );
            }
            if !crate::widgets::is_collecting_widgets() {
                self.settings_search = search;
            }
        }
        if self.page() == Page::Skin && self.skin_page && self.profile_name.is_none() {
            let mut name = self.skin.name.clone();
            if name.y >= top && name.y + name.height <= bottom {
                // Red while what is typed is no name, which leaving the box refuses.
                name.text_color = if crate::offline_name::is_valid_choice(&name.value) {
                    rgba(224, 224, 224, 255)
                } else {
                    rgba(255, 85, 85, 255)
                };
                name.draw(batch, atlas, None);
            }
            self.skin.name = name;
        }
        if matches!(self.page(), Page::CustomButton(_)) {
            let mut field = self.custom_send.clone();
            if field.y >= top && field.y + field.height <= bottom {
                field.draw(batch, atlas, None);
            }
            self.custom_send = field;
        }
        if matches!(self.page(), Page::CustomDraw(_)) {
            self.painter.draw(batch, atlas);
        }
        // An image just kept, into its slot of the atlas: the button wears it at once.
        if let Some((id, pixels)) = self.painter.upload.take()
            && let Some(r) = atlas.sprites.get(&own_buttons::sprite(id))
        {
            batch.patches.push(crate::font::Patch {
                x: (r.u0 * atlas.width as f32).round() as u32,
                y: (r.v0 * atlas.height as f32).round() as u32,
                width: own_buttons::SIZE,
                height: own_buttons::SIZE,
                rgba: pixels,
            });
        }
        FrameDraw::Tooltip(tooltip.map(|(lines, rect, pos, _)| (lines, rect, pos)))
    }
}
