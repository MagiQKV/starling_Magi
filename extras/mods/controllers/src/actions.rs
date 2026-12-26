//! The controller's side of screen action buttons (Done / Back / Cancel / Apply / Options / Exit):
//! discovers them from `ScreenWidgets::children()`, reserves space for their button glyph in place
//! via `ScreenWidgets::set_message` (no `rebuildWidgets`), draws the crisp glyph in
//! `screen_render_post`, and restores the original button text when mouse/keyboard takes over.
use crate::gamepad::{Button, MenuJob, Rect};
use crate::pad_glyph::{self, Glyph, Glyphs};
use mod_api::client::widgets::{ScreenChild, ScreenWidgetId};
use mod_api::text::TextContent;
use mod_api::{ClientHost, GuiCanvas, Text};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// Semantic screen button roles recognized by the controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Done,
    Back,
    Cancel,
    Apply,
    Options,
    Exit,
}

/// One discovered action button on the current screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DeclaredAction {
    pub(crate) id: Option<ScreenWidgetId>,
    pub(crate) action: Action,
    pub(crate) rect: Rect,
    pub(crate) enabled: bool,
}

/// The menu jobs that can do a declared job.
const ACTION_JOBS: [MenuJob; 3] = [MenuJob::Alternate, MenuJob::Back, MenuJob::Extra];

/// Leading spacing prepended via `set_message` while a left-side glyph is shown so centered
/// button text stays clear of the glyph art without modifying engine code or rebuilding widgets.
const GLYPH_LABEL_PAD: &str = "    ";

/// The declared button `job` presses on this screen, if any.
pub(crate) fn action_for_job(job: MenuJob, declared: &[DeclaredAction]) -> Option<DeclaredAction> {
    let find = |action| {
        declared
            .iter()
            .find(|d| d.action == action && d.enabled)
            .copied()
    };
    let leave = || {
        find(Action::Back)
            .or_else(|| find(Action::Cancel))
            .or_else(|| find(Action::Done))
    };
    match job {
        MenuJob::Alternate => find(Action::Apply).or_else(|| find(Action::Options)),
        MenuJob::Back => leave().or_else(|| find(Action::Exit)),
        // B is taken by leaving the screen: Y goes to the exit.
        MenuJob::Extra => leave().and_then(|_| find(Action::Exit)),
        _ => None,
    }
}

/// Where a glyph `wide` goes on a button: inside its left end (or right), centred on its height.
/// `None` when the button is too small for it or isn't all in the view.
pub(crate) fn glyph_at(
    [x, y, w, h]: Rect,
    wide: f32,
    (view_w, view_h): (f32, f32),
    right: bool,
) -> Option<(f32, f32)> {
    const INSET: f32 = 4.0;
    let fits = w >= wide + 2.0 * INSET && h >= pad_glyph::HEIGHT;
    let shown = x >= 0.0 && y >= 0.0 && x + w <= view_w && y + h <= view_h;
    (fits && shown).then(|| {
        let at = if right {
            x + w - INSET - wide + 2.0
        } else {
            x + INSET
        };
        (at, y + ((h - 8.0) / 2.0).floor())
    })
}

const SCREEN_KEY_ROLES: &[(&str, Action)] = &[
    ("gui.done", Action::Done),
    ("menu.returnToGame", Action::Done),
    ("gui.ok", Action::Done),
    ("gui.acknowledge", Action::Done),
    ("gui.toTitle", Action::Done),
    ("gui.back", Action::Back),
    ("gui.cancel", Action::Cancel),
    ("gui.no", Action::Cancel),
    ("sunrise.options.undo", Action::Apply),
    ("gui.apply", Action::Apply),
    ("menu.options", Action::Options),
    ("menu.quit", Action::Exit),
    ("menu.returnToMenu", Action::Exit),
    ("menu.disconnect", Action::Exit),
];

/// Classify a screen button message into a controller action role from its translation key or text.
pub(crate) fn classify_action_text(host: &dyn ClientHost, text: &Text) -> Option<Action> {
    if let TextContent::Translatable { key, .. } = &text.content
        && let Some((_, action)) = SCREEN_KEY_ROLES.iter().find(|(k, _)| *k == key)
    {
        return Some(*action);
    }
    let plain = host.text_string(text);
    let trimmed = plain.trim();
    if trimmed.is_empty() {
        return None;
    }
    for &(key, action) in SCREEN_KEY_ROLES {
        if let Some(translated) = host.translate(key)
            && translated.trim() == trimmed
        {
            return Some(action);
        }
    }
    match trimmed {
        "Done" | "Back to Game" | "OK" => Some(Action::Done),
        "Back" => Some(Action::Back),
        "Cancel" | "No" => Some(Action::Cancel),
        "Undo" | "Apply" => Some(Action::Apply),
        "Options..." => Some(Action::Options),
        "Quit Game" | "Save and Quit to Title" | "Disconnect" => Some(Action::Exit),
        _ => None,
    }
}

/// Per-screen tracking of discovered action buttons and `set_message` decorations.
#[derive(Default)]
pub(crate) struct ActionsState {
    /// Original unpadded widget messages saved before we apply `GLYPH_LABEL_PAD`.
    originals: HashMap<ScreenWidgetId, Text>,
    /// Widget IDs currently padded via `ScreenWidgets::set_message`.
    decorated: HashSet<ScreenWidgetId>,
    /// Last discovered action buttons on the open screen.
    declared: Vec<DeclaredAction>,
    /// Last labelled widgets for `/pad status` `undeclared`.
    labelled: Vec<(String, Rect)>,
    /// Last screen viewport size seen during draw, for `/pad status`.
    last_view: (f32, f32),
}

impl ActionsState {
    /// Clear screen-local caches when a screen closes or switches.
    pub(crate) fn clear(&mut self) {
        self.originals.clear();
        self.decorated.clear();
        self.declared.clear();
        self.labelled.clear();
    }

    /// Restore all original messages on the currently open screen (e.g. when switching back to
    /// mouse/keyboard or disabling the controller).
    pub(crate) fn restore_all(&mut self, host: &mut dyn ClientHost) {
        if self.decorated.is_empty() {
            return;
        }
        let to_restore: Vec<(ScreenWidgetId, Text)> = self
            .decorated
            .drain()
            .filter_map(|id| self.originals.get(&id).cloned().map(|orig| (id, orig)))
            .collect();
        if let Some(widgets) = host.screen_widgets() {
            for (id, orig) in to_restore {
                let _ = widgets.set_message(id, orig);
            }
        }
    }

    /// Inspect live `ScreenWidgets::children()`, update discovered actions, and apply or clear
    /// `set_message` padding in place so button labels never collide with action glyphs.
    pub(crate) fn sync(
        &mut self,
        host: &mut dyn ClientHost,
        glyphs_on: bool,
        binding_wait: bool,
        focus_rect: Option<Rect>,
        glyphs: Glyphs,
    ) {
        let Some(children) = host.screen_widgets().map(|w| w.children().to_vec()) else {
            self.clear();
            return;
        };
        let live_ids: HashSet<ScreenWidgetId> = children.iter().map(|c| c.id).collect();
        self.originals.retain(|id, _| live_ids.contains(id));
        self.decorated.retain(|id| live_ids.contains(id));

        let mut declared = Vec::new();
        let mut labelled = Vec::new();
        for child in &children {
            if !child.visible {
                continue;
            }
            let Some(orig) = self.original_message(child) else {
                continue;
            };
            let plain = host.text_string(&orig);
            if !plain.is_empty() {
                labelled.push((plain, child.rect));
            }
            if !binding_wait && let Some(action) = classify_action_text(host, &orig) {
                declared.push(DeclaredAction {
                    id: Some(child.id),
                    action,
                    rect: child.rect,
                    enabled: child.is_active(),
                });
            }
        }
        self.declared = declared;
        self.labelled = labelled;

        if !glyphs_on || binding_wait {
            self.restore_all(host);
            return;
        }

        let view = self.view_size(host);
        let confirm = Glyph::menu(MenuJob::Confirm, glyphs);
        let mut want_padded: HashSet<ScreenWidgetId> = HashSet::new();
        for job in ACTION_JOBS {
            let Some(d) = action_for_job(job, &self.declared) else {
                continue;
            };
            let shown =
                if d.action == Action::Exit && focus_rect.is_some_and(|r| same_rect(r, d.rect)) {
                    confirm
                } else {
                    Glyph::menu(job, glyphs)
                };
            let wide = pad_glyph::width(shown);
            if glyph_at(d.rect, wide, view, false).is_some()
                && let Some(id) = d.id
            {
                want_padded.insert(id);
            }
        }

        // Compute message diffs before borrowing `host.screen_widgets()` mutably.
        let mut updates: Vec<(ScreenWidgetId, Text)> = Vec::new();
        let stale: Vec<ScreenWidgetId> = self
            .decorated
            .iter()
            .copied()
            .filter(|id| !want_padded.contains(id))
            .collect();
        for id in stale {
            self.decorated.remove(&id);
            if let Some(orig) = self.originals.get(&id).cloned() {
                updates.push((id, orig));
            }
        }
        for id in want_padded {
            if self.decorated.contains(&id) {
                continue;
            }
            if let Some(child) = children.iter().find(|c| c.id == id)
                && let Some(orig) = self.original_message(child)
            {
                self.originals.entry(id).or_insert_with(|| orig.clone());
                let padded = Text::literal(GLYPH_LABEL_PAD).append(orig);
                updates.push((id, padded));
                self.decorated.insert(id);
            }
        }
        if !updates.is_empty()
            && let Some(widgets) = host.screen_widgets()
        {
            for (id, msg) in updates {
                let _ = widgets.set_message(id, msg);
            }
        }
    }

    fn original_message(&self, child: &ScreenChild) -> Option<Text> {
        if let Some(orig) = self.originals.get(&child.id) {
            return Some(orig.clone());
        }
        child.message.clone()
    }

    fn view_size(&self, host: &dyn ClientHost) -> (f32, f32) {
        if self.last_view.0 > 0.0 && self.last_view.1 > 0.0 {
            return self.last_view;
        }
        if let (Some([w, h]), Some(scale)) = (host.window_size(), host.gui_scale()) {
            let s = scale.max(1) as f32;
            return ((w as f32 / s).ceil(), (h as f32 / s).ceil());
        }
        (427.0, 240.0)
    }

    /// The declared button `button` acts on right now, if any.
    pub(crate) fn target_for_button(&self, button: Button) -> Option<DeclaredAction> {
        action_for_job(MenuJob::of(button)?, &self.declared)
    }

    /// Compute the glyphs drawn over the open screen's buttons and focused slider/field.
    pub(crate) fn glyphs_to_draw(
        &self,
        host: &dyn ClientHost,
        view: (f32, f32),
        glyphs_on: bool,
        focus_mode: bool,
        glyphs: Glyphs,
    ) -> Vec<(Glyph, f32, f32)> {
        if !glyphs_on {
            return Vec::new();
        }
        let focus = host.screen_focus().filter(|_| focus_mode);
        let confirm = Glyph::menu(MenuJob::Confirm, glyphs);
        let mut out = Vec::new();
        // A on a focused text field opens the keyboard: draw at the right end so text stays clear.
        if let Some(focus) = focus
            && host.is_input_captured()
            && let Some((x, y)) = glyph_at(focus.rect, pad_glyph::width(confirm), view, true)
        {
            out.push((confirm, x, y));
        }
        for job in ACTION_JOBS {
            let Some(d) = action_for_job(job, &self.declared) else {
                continue;
            };
            let shown =
                if d.action == Action::Exit && focus.is_some_and(|f| same_rect(f.rect, d.rect)) {
                    confirm
                } else {
                    Glyph::menu(job, glyphs)
                };
            if let Some((x, y)) = glyph_at(d.rect, pad_glyph::width(shown), view, false) {
                out.push((shown, x, y));
            }
        }
        out
    }

    /// Draw action glyphs during `screen_render_post`.
    pub(crate) fn draw(
        &mut self,
        canvas: &mut dyn GuiCanvas,
        host: &dyn ClientHost,
        glyphs_on: bool,
        focus_mode: bool,
        glyphs: Glyphs,
    ) {
        let [w, h] = canvas.size();
        self.last_view = (w, h);
        for (glyph, x, y) in self.glyphs_to_draw(host, (w, h), glyphs_on, focus_mode, glyphs) {
            pad_glyph::draw(canvas, glyph, x, y, 1.0);
        }
    }

    /// `/pad status`: `actions`.
    pub(crate) fn status_actions(&self) -> Vec<Value> {
        self.declared
            .iter()
            .map(|d| {
                json!({
                    "action": format!("{:?}", d.action),
                    "rect": d.rect,
                    "enabled": d.enabled,
                })
            })
            .collect()
    }

    /// `/pad status`: `glyphs`.
    pub(crate) fn status_glyphs(
        &self,
        host: &dyn ClientHost,
        glyphs_on: bool,
        focus_mode: bool,
        glyphs: Glyphs,
    ) -> Vec<Value> {
        let view = self.view_size(host);
        self.glyphs_to_draw(host, view, glyphs_on, focus_mode, glyphs)
            .into_iter()
            .map(|(glyph, x, y)| {
                json!({
                    "button": format!("{:?}", glyph.part()),
                    "label": glyph.label(),
                    "at": [x, y],
                    "rect": pad_glyph::rect(glyph, x, y),
                    "sprite": glyph.status_sprite(),
                })
            })
            .collect()
    }

    /// `/pad status`: buttons labelled Done, Back or Cancel that didn't classify as declared.
    pub(crate) fn status_undeclared(&self, host: &dyn ClientHost) -> Vec<String> {
        let names = [
            ("gui.done", "Done"),
            ("gui.back", "Back"),
            ("gui.cancel", "Cancel"),
        ]
        .map(|(key, fallback)| host.translate(key).unwrap_or_else(|| fallback.to_owned()));
        self.labelled
            .iter()
            .filter(|(label, _)| names.iter().any(|n| n == label.trim()))
            .filter(|(_, rect)| !self.declared.iter().any(|d| same_rect(d.rect, *rect)))
            .map(|(label, _)| label.clone())
            .collect()
    }
}

fn same_rect(a: Rect, b: Rect) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.5)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declared(id: u64, action: Action, enabled: bool) -> DeclaredAction {
        DeclaredAction {
            id: Some(ScreenWidgetId::from_raw(id)),
            action,
            rect: [0.0, 0.0, 100.0, 20.0],
            enabled,
        }
    }

    fn does(button: Button, on: &[DeclaredAction]) -> Option<Action> {
        action_for_job(MenuJob::of(button)?, on).map(|d| d.action)
    }

    #[test]
    fn b_leaves_the_screen_back_first() {
        let on = [
            declared(1, Action::Done, true),
            declared(2, Action::Cancel, true),
            declared(3, Action::Back, true),
        ];
        assert_eq!(does(Button::East, &on), Some(Action::Back));
        assert_eq!(does(Button::East, &on[..2]), Some(Action::Cancel));
        assert_eq!(does(Button::East, &on[..1]), Some(Action::Done));
    }

    #[test]
    fn a_disabled_button_does_nothing() {
        let on = [
            declared(1, Action::Apply, false),
            declared(2, Action::Done, false),
        ];
        assert_eq!(does(Button::West, &on), None);
        assert_eq!(does(Button::East, &on), None);
    }

    #[test]
    fn x_applies_or_opens_the_options() {
        let on = [
            declared(1, Action::Options, true),
            declared(2, Action::Apply, true),
        ];
        assert_eq!(does(Button::West, &on), Some(Action::Apply));
        assert_eq!(does(Button::West, &on[..1]), Some(Action::Options));
    }

    #[test]
    fn the_exit_is_b_with_nothing_to_leave_by_else_y() {
        let title = [declared(1, Action::Exit, true)];
        assert_eq!(does(Button::East, &title), Some(Action::Exit));
        assert_eq!(does(Button::North, &title), None);
        let pause = [
            declared(1, Action::Back, true),
            declared(2, Action::Exit, true),
        ];
        assert_eq!(does(Button::East, &pause), Some(Action::Back));
        assert_eq!(does(Button::North, &pause), Some(Action::Exit));
    }

    #[test]
    fn a_glyph_goes_on_a_button_it_fits_in_the_view() {
        let view = (320.0, 240.0);
        let button = [10.0, 20.0, 150.0, 20.0];
        assert_eq!(glyph_at(button, 10.0, view, false), Some((14.0, 26.0)));
        assert_eq!(glyph_at(button, 10.0, view, true), Some((148.0, 26.0)));
        assert_eq!(glyph_at([10.0, 20.0, 15.0, 20.0], 10.0, view, false), None);
        assert_eq!(glyph_at([10.0, 20.0, 150.0, 8.0], 10.0, view, false), None);
        assert_eq!(
            glyph_at([10.0, 20.0, 150.0, 12.0], 12.0, view, false),
            Some((14.0, 22.0))
        );
        assert_eq!(glyph_at([10.0, 20.0, 150.0, 11.0], 12.0, view, false), None);
        assert_eq!(glyph_at(button, 10.0, (120.0, 240.0), false), None);
    }

    #[test]
    fn a_screen_that_declares_nothing_keeps_its_buttons() {
        for job in ACTION_JOBS {
            assert_eq!(does(job.button(), &[]), None);
        }
    }
}
