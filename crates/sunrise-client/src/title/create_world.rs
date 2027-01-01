//! CreateWorldScreen: the Game, World and More tabs under a MenuTabBar, with
//! Create New World and Cancel in a 33-pixel footer.
use super::{Button, Title, preset_editors::PresetEditorFactories};
use crate::{
    hud::{HudAtlas, HudBatch},
    text::Text,
    ui,
};

/// MenuTabBar.HEIGHT: the header above the tab area.
const TAB_BAR: f32 = 24.0;
/// HeaderAndFooterLayout's default footer height.
const FOOTER: f32 = 33.0;
const TABS: [&str; 3] = [
    "createWorld.tab.game.title",
    "createWorld.tab.world.title",
    "createWorld.tab.more.title",
];
pub use sunrise_sim::save::DIFFICULTIES;
pub use sunrise_sim::world_options::WorldOptions;

impl super::Title {
    /// The live Alt state (`Minecraft.hasAltDown`) for an open Create New World screen
    /// and the flat and buffet screens it returns from.
    pub fn set_alt_down(&mut self, alt: bool) {
        use super::Mode;
        if let Mode::Create { options, .. }
        | Mode::CreateFlat { options, .. }
        | Mode::CreateBuffet { options, .. } = &mut self.mode
        {
            options.alt_down = alt;
        }
    }
}

/// `Mth.roundToward`: up to a multiple of `step`.
fn round_toward(value: f32, step: f32) -> f32 {
    (value / step).ceil() * step
}
/// MenuTabBar.arrangeElements: the first tab's x and every tab's width.
fn tabs(w: f32) -> (f32, f32) {
    let width = w.min(400.0) - 28.0;
    (
        round_toward(((w - width) / 2.0).trunc(), 2.0),
        round_toward((width / TABS.len() as f32).trunc(), 2.0),
    )
}
/// The tab under the pointer.
pub(super) fn tab_at(w: f32, (x, y): (f32, f32)) -> Option<usize> {
    let (x0, width) = tabs(w);
    ((0.0..TAB_BAR).contains(&y) && x >= x0)
        .then(|| ((x - x0) / width) as usize)
        .filter(|i| *i < TABS.len())
}
/// `TabNavigationBar.tabs.size()`: the last tab Ctrl+0 and Ctrl+4..9 land on.
pub(super) fn tab_count() -> usize {
    TABS.len()
}
/// `InputConstants.Key.getNumericKeyValue`: the digit a key stands for, on the
/// number row or the keypad, and 0 for the `0` key. `None` for every other key.
fn numeric_key(key: winit::keyboard::KeyCode) -> Option<u8> {
    use winit::keyboard::KeyCode;
    Some(match key {
        KeyCode::Digit0 | KeyCode::Numpad0 => 0,
        KeyCode::Digit1 | KeyCode::Numpad1 => 1,
        KeyCode::Digit2 | KeyCode::Numpad2 => 2,
        KeyCode::Digit3 | KeyCode::Numpad3 => 3,
        KeyCode::Digit4 | KeyCode::Numpad4 => 4,
        KeyCode::Digit5 | KeyCode::Numpad5 => 5,
        KeyCode::Digit6 | KeyCode::Numpad6 => 6,
        KeyCode::Digit7 | KeyCode::Numpad7 => 7,
        KeyCode::Digit8 | KeyCode::Numpad8 => 8,
        KeyCode::Digit9 | KeyCode::Numpad9 => 9,
        _ => return None,
    })
}
/// `TabNavigationBar.getNextTabIndex`: the tab Ctrl plus `key` asks for, before
/// `Mth.clamp` to the tabs there are. A digit is `floorMod(key - 1, 10)`, so
/// Ctrl+1 is the first tab and Ctrl+0 the tenth; Tab steps one tab forward,
/// or back with Shift, wrapping. Every Create World tab is active, so the
/// walk never has to skip one. `None` where the key is neither a digit nor
/// Tab, which the bar ignores and the screen reads itself.
pub(super) fn next_tab_index(
    tab: usize,
    key: winit::keyboard::KeyCode,
    shift: bool,
) -> Option<usize> {
    if let Some(digit) = numeric_key(key) {
        return Some((i32::from(digit) - 1).rem_euclid(10) as usize);
    }
    if key != winit::keyboard::KeyCode::Tab {
        return None;
    }
    let next = tab as i32 + if shift { -1 } else { 1 };
    Some(next.rem_euclid(TABS.len() as i32) as usize)
}
/// GridLayoutTab.doLayout: the open tab's grid, aligned at (0.5, 1/6) in the
/// area between the tab bar and the footer.
fn grid(w: f32, h: f32, tab: usize) -> (f32, f32) {
    // Game: the labelled name box (9 + 4 + 20) and three buttons, 8 apart.
    // World: a button row, the labelled seed box and the SwitchGrid
    // (4 + 20 + 4 + 20 under its empty spacer row). More: three buttons.
    let (gw, gh) = match tab {
        0 => (210.0, 117.0),
        1 => (310.0, 117.0),
        _ => (210.0, 76.0),
    };
    let area = h - TAB_BAR - FOOTER;
    (
        ((w - gw) * 0.5).trunc(),
        TAB_BAR + ((area - gh) * 0.166_666_67).trunc(),
    )
}
/// The text box of `tab`: 0 the name (Game tab), 1 the seed (World tab).
pub(super) fn field_rect(w: f32, h: f32, tab: usize) -> Option<(u8, [f32; 4])> {
    let (gx, gy) = grid(w, h, tab);
    match tab {
        0 => Some((0, [gx + 1.0, gy + 13.0, 208.0, 20.0])),
        1 => Some((1, [gx, gy + 41.0, 308.0, 20.0])),
        _ => None,
    }
}
/// The text box under the pointer: 0 the name, 1 the seed.
pub(super) fn field_at(w: f32, h: f32, tab: usize, (x, y): (f32, f32)) -> Option<u8> {
    let (id, [fx, fy, fw, fh]) = field_rect(w, h, tab)?;
    ui::hovered((x, y), fx, fy, fw, fh).then_some(id)
}

fn tr(key: &str) -> String {
    Text::translate(key, &[]).plain()
}
/// `CycleButton`'s "Label: Value" (`options.generic_value`).
fn labelled(key: &str, value: String) -> String {
    Text::translate(
        "options.generic_value",
        &[Text::translate(key, &[]), Text::literal(value)],
    )
    .plain()
}
fn on_off(on: bool) -> String {
    tr(if on { "options.on" } else { "options.off" })
}
fn game_mode(creative: bool, hardcore: bool) -> &'static str {
    match (creative, hardcore) {
        (true, _) => "selectWorld.gameMode.creative",
        (false, true) => "selectWorld.gameMode.hardcore",
        (false, false) => "selectWorld.gameMode.survival",
    }
}

/// The open tab's buttons and the footer's.
pub(super) fn buttons(
    w: f32,
    h: f32,
    creative: bool,
    o: &WorldOptions,
    editors: Option<&PresetEditorFactories>,
) -> Vec<Button> {
    let b = |x: f32, y: f32, w: f32, label: String, enabled: bool, id: u8| Button {
        x,
        y,
        w,
        label,
        text: None,
        enabled,
        id,
        icon: None,
        trailing: None,
    };
    let (gx, gy) = grid(w, h, o.tab);
    let mut buttons = match o.tab {
        0 => vec![
            b(
                gx,
                gy + 41.0,
                210.0,
                labelled("selectWorld.gameMode", tr(game_mode(creative, o.hardcore))),
                true,
                20,
            ),
            b(
                gx,
                gy + 69.0,
                210.0,
                labelled(
                    "options.difficulty",
                    tr(&format!(
                        "options.difficulty.{}",
                        DIFFICULTIES[o.difficulty()]
                    )),
                ),
                !o.hardcore,
                23,
            ),
            b(
                gx,
                gy + 97.0,
                210.0,
                labelled("selectWorld.allowCommands", on_off(o.commands(creative))),
                !o.hardcore,
                24,
            ),
        ],
        1 => vec![
            b(
                gx,
                gy,
                150.0,
                labelled("selectWorld.mapType", o.preset_label()),
                true,
                25,
            ),
            // PresetEditor.EDITORS: flat worlds have CreateFlatWorldScreen, the
            // single-biome preset CreateBuffetWorldScreen; the other presets
            // have no editor, so the button is disabled for them.
            b(
                gx + 160.0,
                gy,
                150.0,
                tr("selectWorld.customizeType"),
                editors.is_some_and(|editors| editors.has_editor(o.preset_id()))
                    || (o.custom_preset.is_none()
                        && matches!(
                            o.world_type,
                            crate::save::WorldPreset::Flat
                                | crate::save::WorldPreset::SingleBiomeSurface
                        )),
                26,
            ),
            // SwitchGrid: 44-wide value-only buttons at the grid's right.
            b(gx + 266.0, gy + 73.0, 44.0, on_off(o.structures), true, 27),
            b(
                gx + 266.0,
                gy + 97.0,
                44.0,
                on_off(o.bonus_chest()),
                !o.hardcore,
                28,
            ),
        ],
        // The More tab, as vanilla lays it out: Game Rules, Experiments
        // (the resources' feature packs), Data Packs.
        _ => [
            "selectWorld.gameRules",
            "selectWorld.experiments",
            "selectWorld.dataPacks",
        ]
        .iter()
        .enumerate()
        .map(|(i, key)| b(gx, gy + 28.0 * i as f32, 210.0, tr(key), true, 29 + i as u8))
        .collect(),
    };
    // The footer: two 150-wide buttons 8 apart, centred in its 33 pixels.
    let x = ((w - 308.0) * 0.5).trunc();
    buttons.push(b(
        x,
        h - 27.0,
        150.0,
        crate::lang::get_or("selectWorld.create", "Create New World"),
        true,
        21,
    ));
    buttons.push(b(
        x + 158.0,
        h - 27.0,
        150.0,
        crate::lang::get_or("gui.cancel", "Cancel"),
        true,
        22,
    ));
    buttons
}

/// What button `b` of the screen narrates: the cycle buttons their message
/// and the value a click moves to, the SwitchGrid switches their label (and
/// info) around their value, each with its tooltip; in the order the screen
/// adds them (the tab's widgets after the tab bar, the footer last).
pub(super) fn button_narration(
    b: &Button,
    creative: bool,
    o: &WorldOptions,
) -> crate::widgets::Narratable {
    use crate::widgets::{Narratable, join_for_narration as join};
    let rect = [b.x, b.y, b.w, 20.0];
    let cycle = |next: String| Narratable::cycle(b.label.clone(), next, rect, b.enabled);
    // SwitchGrid: a value-only CycleButton named `""`, narrated as
    // joinForNarration(label, its default narration[, info]).
    let switch = |label: &str, info: Option<&str>, value: bool| {
        let own = Text::translate(
            "options.generic_value",
            &[Text::literal(""), Text::literal(on_off(value))],
        )
        .plain();
        let own = Text::translate("gui.narrate.button", &[Text::literal(own)]).plain();
        let title = match info {
            Some(info) => join(&[&tr(label), &own, &tr(info)]),
            None => join(&[&tr(label), &own]),
        };
        let n = Narratable::new(
            crate::widgets::What::NamedCycle {
                title,
                next: on_off(!value),
                active: b.enabled,
            },
            rect,
        );
        match info {
            Some(info) => n.hint(tr(info)),
            None => n,
        }
    };
    let narratable = match b.id {
        // Survival, Hardcore, Creative.
        20 => {
            let next = match (creative, o.hardcore) {
                (false, false) => game_mode(false, true),
                (false, true) => game_mode(true, false),
                _ => game_mode(false, false),
            };
            cycle(tr(next)).hint(tr(&format!("{}.info", game_mode(creative, o.hardcore))))
        }
        23 => cycle(tr(&format!(
            "options.difficulty.{}",
            DIFFICULTIES[(o.difficulty + 1) % DIFFICULTIES.len()]
        )))
        .hint(tr(&format!(
            "options.difficulty.{}.info",
            DIFFICULTIES[o.difficulty()]
        ))),
        24 => cycle(on_off(!o.commands(creative))).hint(tr("selectWorld.allowCommands.info")),
        25 => {
            let n = cycle(super::preset_editors::preset_label(o.cycled_preset(1)));
            if o.custom_preset.is_none() && o.world_type == crate::save::WorldPreset::Amplified {
                n.hint(tr("generator.minecraft.amplified.info"))
            } else {
                n
            }
        }
        27 => switch(
            "selectWorld.mapFeatures",
            Some("selectWorld.mapFeatures.info"),
            o.structures,
        ),
        28 => switch("selectWorld.bonusItems", None, o.bonus_chest()),
        _ => Narratable::button(b.label.clone(), rect, b.enabled),
    };
    // The World tab adds its type and Customize row before the seed box,
    // which Sunrise draws first; the footer is tab order group 1.
    narratable.order(match b.id {
        25 | 26 => -1,
        21 | 22 => 1,
        _ => 0,
    })
}

impl Title {
    /// Everything but the buttons, which `draw` adds after.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_create(
        &self,
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        cursor: (f32, f32),
        name: &str,
        seed: &str,
        focus: u8,
        o: &WorldOptions,
        phases: &mut dyn FnMut(crate::screen_draw::RenderPhase, &mut HudBatch),
    ) {
        let (w, h) = (batch.width.ceil(), batch.height.ceil());
        // extractMenuBackground: the tab header strip, the menu background under it.
        let [left, top, bg_w, bg_h] = if batch.content_clip().is_some() {
            batch.target_rect()
        } else {
            [0.0, 0.0, w, h]
        };
        let start = batch.vertices.len();
        ui::tiled(
            batch,
            atlas,
            "gui/tab_header_background",
            left,
            top,
            bg_w,
            TAB_BAR - top,
            16.0,
            u32::MAX,
        );
        ui::menu_background(
            batch,
            atlas,
            left,
            TAB_BAR,
            bg_w,
            bg_h + top - TAB_BAR,
            false,
        );
        batch.full_target_since(start);
        phases(crate::screen_draw::RenderPhase::Background, batch);
        // MenuTabBar: header separators either side of the tabs.
        let (x0, tw) = tabs(w);
        let right = x0 + tw * TABS.len() as f32;
        // TabNavigationBar: the tab under the mouse, else the open one, each a
        // GridLayoutTab with no extra narration. The screen adds it first.
        crate::widgets::narratable(|| {
            use crate::widgets::{ListKind, Narratable, Row};
            let tab = |i: usize| {
                let mut row = Row::new(i, tr(TABS[i]));
                row.hint = Some(String::new());
                row
            };
            Narratable::list(
                ListKind::Tabs,
                TABS.len(),
                tab_at(w, cursor).map(tab),
                Some(tab(o.tab)),
                [x0, 0.0, right - x0, TAB_BAR],
            )
            .key(crate::widgets::key_of(&"create_world/tabs"))
            .order(-2)
        });
        for (x, width) in [(0.0, x0), (right, w - right)] {
            ui::tiled_sized(
                batch,
                atlas,
                "gui/header_separator",
                x,
                TAB_BAR - 2.0,
                width,
                2.0,
                [32.0, 2.0],
                u32::MAX,
            );
        }
        for (i, key) in TABS.iter().enumerate() {
            let x = x0 + tw * i as f32;
            let selected = o.tab == i;
            let label = Text::translate(key, &[]);
            ui::tab_button(
                batch,
                atlas,
                ui::TabButtonSpec {
                    rect: [x, 0.0, tw, TAB_BAR],
                    label: &label,
                    selected,
                    active: true,
                    hovered: ui::hovered(cursor, x, 0.0, tw, TAB_BAR),
                    now_ms: crate::hud_overlays::now_ms(),
                    header_bar: true,
                    record_label: true,
                    target_when_inactive: true,
                },
            );
        }
        let (gx, gy) = grid(w, h, o.tab);
        let label = |batch: &mut HudBatch, key: &str, x: f32, y: f32| {
            batch.text_styled(atlas, &Text::translate(key, &[]), x, y, u32::MAX, true);
        };
        match o.tab {
            0 => {
                // CommonLayouts.labeledElement, centred in the 210 column.
                label(batch, "selectWorld.enterName", gx + 1.0, gy);
                self.create_field(
                    atlas,
                    batch,
                    (super::WORLD_NAME, name, 32),
                    [gx + 1.0, gy + 13.0, 208.0],
                    focus == 0,
                    None,
                );
                // Its tooltip: the folder the world will be saved in.
                crate::widgets::last_narratable(|n| {
                    n.hint = Some(
                        Text::translate(
                            "selectWorld.targetFolder",
                            &[Text::literal(&self.create_result_folder)],
                        )
                        .plain(),
                    );
                });
            }
            1 => {
                label(batch, "selectWorld.enterSeed", gx, gy + 28.0);
                self.create_field(
                    atlas,
                    batch,
                    (super::WORLD_SEED, seed, 32),
                    [gx, gy + 41.0, 308.0],
                    focus == 1,
                    Some("selectWorld.seedInfo"),
                );
                // SwitchGrid labels, centred on their switch rows.
                label(batch, "selectWorld.mapFeatures", gx, gy + 78.0);
                label(batch, "selectWorld.bonusItems", gx, gy + 102.0);
            }
            _ => {}
        }
        // The footer separator, drawn over the screen.
        ui::tiled_sized(
            batch,
            atlas,
            "gui/footer_separator",
            0.0,
            h - FOOTER - 2.0,
            w,
            2.0,
            [32.0, 2.0],
            u32::MAX,
        );
    }
    /// An EditBox; `hint` shows while it is empty and unfocused.
    fn create_field(
        &self,
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        (id, value, max): (crate::clipboard::FieldId, &str, usize),
        [x, y, width]: [f32; 3],
        focused: bool,
        hint: Option<&str>,
    ) {
        let rect = [x, y, width, 20.0];
        self.caret
            .borrow_mut()
            .draw(batch, atlas, (id, value, max), rect, focused, self.started);
        crate::widgets::name_last_edit_box(|| {
            tr(if id == super::WORLD_NAME {
                "selectWorld.enterName"
            } else {
                "selectWorld.enterSeed"
            })
        });
        let field = ui::EditBox::new(x, y, width, 20.0);
        if let Some(hint) = hint
            && value.is_empty()
            && !focused
        {
            batch.text_styled(
                atlas,
                &Text::translate(hint, &[]).with_color(crate::text::DARK_GRAY),
                field.text_x(),
                field.text_y(),
                u32::MAX,
                true,
            );
        }
    }
    /// The hovered or keyboard-focused widget's tooltip (`WidgetTooltipHolder`), wrapped to
    /// Tooltip's 170 pixels.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn create_tooltip(
        &self,
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        cursor: (f32, f32),
        creative: bool,
        focus: u8,
        o: &WorldOptions,
        tooltip_focus: super::TooltipFocus,
    ) {
        let (w, h) = (batch.width.ceil(), batch.height.ceil());
        let (gx, gy) = grid(w, h, o.tab);
        let mut tip: Option<(Text, [f32; 4], ui::WidgetTooltipPositioner, bool)> = None;
        let mut consider = |rect: [f32; 4], focused: bool, build: &dyn Fn() -> Text| {
            let hovered = ui::hovered(cursor, rect[0], rect[1], rect[2], rect[3]);
            let Some(positioner) =
                ui::widget_tooltip_display(hovered, focused, tooltip_focus.keyboard_input)
            else {
                return;
            };
            // Vanilla `WidgetTooltipHolder.refreshTooltipForNextRenderPass` passes `isFocused`
            // as `replaceExisting`, so a focused widget's tooltip beats any hovered-only widget.
            if focused || tip.as_ref().is_none_or(|t| !t.3) {
                tip = Some((build(), rect, positioner, focused));
            }
        };
        let btn_focused = |id: u8| {
            self.focused_button == Some(id)
                || tooltip_focus.nav == Some(super::NavFocus::Button(id))
        };
        match o.tab {
            0 => {
                let name_focused =
                    focus == 0 || tooltip_focus.nav == Some(super::NavFocus::CreateField(0));
                consider([gx + 1.0, gy + 13.0, 208.0, 20.0], name_focused, &|| {
                    Text::translate(
                        "selectWorld.targetFolder",
                        &[Text::literal(&self.create_result_folder).italic()],
                    )
                });
                consider([gx, gy + 41.0, 210.0, 20.0], btn_focused(20), &|| {
                    Text::translate(&format!("{}.info", game_mode(creative, o.hardcore)), &[])
                });
                consider([gx, gy + 69.0, 210.0, 20.0], btn_focused(23), &|| {
                    Text::translate(
                        &format!("options.difficulty.{}.info", DIFFICULTIES[o.difficulty()]),
                        &[],
                    )
                });
                consider([gx, gy + 97.0, 210.0, 20.0], btn_focused(24), &|| {
                    Text::translate("selectWorld.allowCommands.info", &[])
                });
            }
            // WorldTab: the Amplified preset's help text on the type button.
            1 => {
                if o.custom_preset.is_none() && o.world_type == crate::save::WorldPreset::Amplified
                {
                    consider([gx, gy, 150.0, 20.0], btn_focused(25), &|| {
                        Text::translate("generator.minecraft.amplified.info", &[])
                    });
                }
                consider(
                    [gx + 266.0, gy + 73.0, 44.0, 20.0],
                    btn_focused(27),
                    &|| Text::translate("selectWorld.mapFeatures.info", &[]),
                );
            }
            _ => {}
        }
        if let Some((text, rect, positioner, _)) = tip {
            ui::tooltip_widget_styled(
                batch,
                atlas,
                &atlas.font.split(&text, 170.0),
                None,
                positioner,
                cursor,
                rect,
            );
        }
    }
}

#[cfg(test)]
mod create_tooltip_tests {
    use super::*;

    #[test]
    fn keyboard_focused_game_mode_tooltip_beats_hovered_name_and_draws_below_button() {
        let atlas = HudAtlas::boot();
        let mut batch = HudBatch::new(
            [854, 480],
            crate::hud::GuiScale {
                requested: 1,
                unicode: false,
            },
        );
        let (w, h) = (batch.width.ceil(), batch.height.ceil());
        let (gx, gy) = grid(w, h, 0);
        let name_center = (gx + 10.0, gy + 20.0);
        let game_mode_rect = [gx, gy + 41.0, 210.0, 20.0];
        let mut title = Title::new(std::path::PathBuf::new(), std::path::Path::new(""), "");
        title.activate_mode(title.new_world());
        let opts = WorldOptions::default();

        // Cursor hovers the earlier Name field while keyboard focus is on Game Mode (id 20):
        // focus wins over hover, and positions BelowOrAbove Game Mode without overlapping it.
        let tooltip_focus = super::super::TooltipFocus {
            nav: Some(super::super::NavFocus::Button(20)),
            keyboard_input: true,
        };
        title.create_tooltip(
            &atlas,
            &mut batch,
            name_center,
            false,
            2,
            &opts,
            tooltip_focus,
        );

        assert!(
            !batch.vertices.is_empty(),
            "keyboard-focused Game Mode button must render its tooltip"
        );
        let min_y = batch
            .vertices
            .iter()
            .map(|v| v.pos[1])
            .fold(f32::INFINITY, f32::min);
        assert!(
            min_y >= game_mode_rect[1] + game_mode_rect[3],
            "BelowOrAbove tooltip top ({min_y}) must sit below Game Mode button bottom ({})",
            game_mode_rect[1] + game_mode_rect[3]
        );
    }

    #[test]
    fn create_target_folder_is_cached_on_name_update_not_recomputed_per_frame() {
        let dir = std::env::temp_dir().join(format!(
            "sunrise-create-folder-cache-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut title = Title::new(dir.clone(), std::path::Path::new(""), "");
        title.activate_mode(title.new_world());
        assert_eq!(title.create_result_folder, "New World");
        // Creating the folder on disk later does not change the cached value on render frames.
        std::fs::create_dir_all(dir.join("New World")).unwrap();
        let atlas = HudAtlas::boot();
        let mut batch = HudBatch::new(
            [854, 480],
            crate::hud::GuiScale {
                requested: 1,
                unicode: false,
            },
        );
        let opts = WorldOptions::default();
        title.create_tooltip(
            &atlas,
            &mut batch,
            (0.0, 0.0),
            false,
            0,
            &opts,
            super::super::TooltipFocus {
                nav: Some(super::super::NavFocus::CreateField(0)),
                keyboard_input: true,
            },
        );
        assert_eq!(title.create_result_folder, "New World");
        // Editing the name recomputes the cached target folder (`WorldCreationUiState.setName`).
        title.type_text("!");
        assert_eq!(title.create_result_folder, "New World!");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
