//! Controller navigation in menus, screens, inventories, prompts, and the on-screen keyboard.
//!
//! Every screen is driven one way:
//! - **Focus mode** (menus, options, title, prompts, mod screens): drives the engine's vanilla
//!   focus purely through `ClientHost::inject_key`, `inject_char`, `inject_pointer_move`,
//!   `inject_pointer_button`, and `inject_scroll`.
//! - **Pointer mode** (inventories, creative, stats, advancements, resource packs, books): moves
//!   a virtual crosshair with the left stick (with magnetic settle/glide via `snap.rs`) and hops
//!   between slots/controls with the D-pad, injecting pointer moves, clicks, keys, and scrolls.
use crate::actions::{Action as ScreenAction, ActionsState};
use crate::canvas_kit;
use crate::craft::{self, DirectCraft};
use crate::gamepad::{self, Button, Edges, PadSettings, PadState, Rect};
use crate::osk::{self, Keyboard};
use crate::pad_cursor;
use crate::pad_glyph::Glyphs;
use crate::snap;
use mod_api::{ClientHost, ClientModifiers, GuiCanvas, KeyAction, ScreenScrollArea};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Instant;

/// How far the stick must lean to step focus.
const STICK_STEP: f32 = 0.55;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MenuTarget {
    pub(crate) rect: Rect,
    pub(crate) is_slot: bool,
}

fn target_center(rect: Rect) -> (f32, f32) {
    (rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0)
}

fn target_kind_str(is_slot: bool) -> &'static str {
    if is_slot { "slot" } else { "widget" }
}

fn area_holds(area: &ScreenScrollArea, rect: Rect) -> bool {
    let [ax, ay, aw, ah] = area.rect;
    let cx = rect[0] + rect[2] / 2.0;
    (ax..ax + aw).contains(&cx) && rect[1] < ay + ah && rect[1] + rect[3] > ay
}

fn area_shows(area: &ScreenScrollArea, rect: Rect) -> bool {
    let [_, ay, _, ah] = area.rect;
    area_holds(area, rect) && rect[1] + 0.5 >= ay && rect[1] + rect[3] <= ay + ah + 0.5
}

fn rect_contains(rect: Rect, pt: (f32, f32)) -> bool {
    pt.0 >= rect[0] && pt.0 < rect[0] + rect[2] && pt.1 >= rect[1] && pt.1 < rect[1] + rect[3]
}

/// The pointer-mode target rectangles at the screen size they were drawn for,
/// to carry the crosshair over when window size or GUI scale changes.
struct PointerLayout {
    screen: String,
    size: (f32, f32),
    rects: Vec<Rect>,
    resized: Option<((f32, f32), u64)>,
}

/// LT held over the crafting book.
#[derive(Clone, Copy)]
pub(crate) struct HeldTrigger {
    /// A was pressed while it was held: it was LT + A, not a category change.
    pub(crate) pressed_a: bool,
}

/// Controller-owned menu state: pointer mode, virtual cursor, snap/glide,
/// repeat timing, the on-screen keyboard, and direct-craft state.
#[derive(Default)]
pub(crate) struct MenuState {
    /// Where the pad put the pointer (GUI pixels); `None` while the mouse has it
    /// (also marks whether the controller is actively driving the open menu).
    pub(crate) pos: Option<(f32, f32)>,
    last_poll: Option<Instant>,
    /// The stick moved the cursor last poll (it settles when let go).
    moving: bool,
    /// Gliding onto a slot or control: from, to, since.
    glide: Option<((f32, f32), (f32, f32), Instant)>,
    /// Where the stick's current movement started.
    gesture: Option<(f32, f32)>,
    /// Pointer mode: the open screen's target centres last poll.
    anchors: Option<(String, Vec<(f32, f32)>)>,
    /// Pointer mode resize tracking.
    pointer_layout: Option<PointerLayout>,
    pub(crate) wheel: [f32; 2],
    /// The held D-pad direction and when it last stepped.
    pub(crate) repeat: Option<(Button, Instant, bool)>,
    /// Pointer buttons the pad holds down (0 = left, 1 = right).
    pub(crate) held: [bool; 2],
    /// The focused widget rect A went down on: letting go injects Enter unless
    /// focus moved or input was cancelled first.
    pub(crate) armed: Option<Rect>,
    /// The OS pointer is hidden while the pad's cursor is drawn.
    os_hidden: bool,
    /// Polls since a menu opened (its widgets are drawn after one frame).
    open_polls: u32,
    /// Monotonic frame counter for resize/prompt settling.
    frame_gen: u64,
    /// The left stick's step direction last poll.
    stick: Option<Button>,
    /// Steps since the held direction went down (sliders speed up).
    repeats: u32,
    /// The on-screen keyboard, open over a text field.
    pub(crate) osk: Option<Keyboard>,
    /// The recipe being crafted straight into the inventory (`craft.rs`).
    pub(crate) craft: Option<DirectCraft>,
    /// LT held over the crafting book.
    pub(crate) trigger: Option<HeldTrigger>,
    /// The keyboard was closed on this screen (it doesn't open by itself again).
    osk_dismissed: bool,
    /// Non-prompt screen underlying an open overlay prompt.
    non_prompt_screen: Option<String>,
    /// Whether the on-screen keyboard was open on `non_prompt_screen` before a prompt opened.
    prompt_osk_was_open: bool,
    /// Last pointer-mode crosshair position on the current non-prompt screen.
    last_pointer_pos: Option<(String, (f32, f32))>,
    /// Which prompt screen ID was active last poll.
    prompt: Option<String>,
    /// Frame when prompt state changed.
    prompt_restart: Option<u64>,
    /// Screen id + crosshair position to restore when a prompt closes.
    prompt_crosshair: Option<(String, (f32, f32))>,
    /// Last screen id observed, to detect screen transitions.
    last_screen: Option<String>,
    /// Remembered focus rects per screen id for `/pad status`.
    remembered: HashMap<String, Rect>,
}

/// Whether two widget rectangles identify the same widget (allowing sub-pixel
/// rounding after scroll-to-reveal).
pub(crate) fn same_rect(a: Rect, b: Rect) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.5)
}

/// Where letting go of A activates: the armed rectangle, if focus is still on it.
fn armed_still_focused(armed: Option<Rect>, focus: Option<Rect>) -> bool {
    matches!((armed, focus), (Some(old), Some(now)) if same_rect(old, now))
}

/// The platform primary modifier (`hasControlDownWithQuirk`: Cmd on macOS, Ctrl elsewhere).
fn primary_modifier() -> ClientModifiers {
    #[cfg(target_os = "macos")]
    {
        ClientModifiers::new(8)
    }
    #[cfg(not(target_os = "macos"))]
    {
        ClientModifiers::new(2)
    }
}

/// Whether a screen id is an overlay prompt over another screen or gameplay.
pub(crate) fn is_prompt_screen(id: &str) -> bool {
    matches!(
        id,
        "dialog" | "server_pack_prompt" | "command_prompt" | "link_prompt" | "code_of_conduct"
    )
}

/// Whether the open screen is driven by the virtual pointer instead of focus navigation.
pub(crate) fn is_pointer_screen(host: &mut dyn ClientHost) -> bool {
    let Some(screen) = host.observed_screen_id() else {
        return false;
    };
    if is_prompt_screen(&screen.id) {
        return false;
    }
    if matches!(
        screen.id.as_str(),
        "inventory" | "creative" | "stats" | "advancements" | "book_view" | "book_edit"
    ) {
        return true;
    }
    if screen.id == "options" {
        let open_folder = host
            .translate("pack.openFolder")
            .unwrap_or_else(|| "Open Pack Folder".to_owned());
        if let Some(widgets) = host.screen_widgets() {
            let messages: Vec<mod_api::Text> = widgets
                .children()
                .iter()
                .filter(|c| c.visible)
                .filter_map(|c| c.message.clone())
                .collect();
            return messages
                .iter()
                .any(|m| host.text_string(m).trim() == open_folder.trim());
        }
    }
    false
}

/// Read-only check used during render hooks (no mutable `screen_widgets` borrow).
pub(crate) fn is_pointer_screen_readonly(screen_id: &str) -> bool {
    matches!(
        screen_id,
        "inventory" | "creative" | "stats" | "advancements" | "book_view" | "book_edit"
    )
}

/// Spatial neighbour finder matching vanilla `ContainerEventHandler.nextFocusPathInDirection`
/// (`focus_nav::focus_step_rect`), used when stepping horizontally out of a focused text field.
fn focus_step_horizontal(from: Rect, right: bool, rects: &[Rect]) -> Option<usize> {
    let lo = |r: &Rect, a: usize| r[a];
    let hi = |r: &Rect, a: usize| r[a] + r[a + 2] - 1.0;
    let bound = |r: &Rect, a: usize, pos: bool| if pos { hi(r, a) } else { lo(r, a) };
    let after = |a: f32, b: f32| if right { a > b + 1e-3 } else { b > a + 1e-3 };
    let mut strip = from;
    strip[0] = bound(&from, 0, right) + if right { 1.0 } else { -1.0 };
    strip[2] = 1.0;
    let first = bound(&strip, 0, !right);

    // Strict pass: overlapping on the vertical axis and past the focused edge.
    let mut strict: Vec<(usize, f32, f32)> = rects
        .iter()
        .enumerate()
        .filter(|(_, r)| !same_rect(**r, from))
        .filter(|(_, r)| lo(r, 1).max(lo(&strip, 1)) <= hi(r, 1).min(hi(&strip, 1)))
        .filter(|(_, r)| {
            let child_first = bound(r, 0, !right);
            after(child_first, first)
                || ((child_first - first).abs() < 1e-3
                    && after(bound(r, 0, right), bound(&strip, 0, right)))
        })
        .map(|(i, r)| (i, bound(r, 0, !right), lo(r, 1)))
        .collect();
    strict.sort_by(|a, b| {
        let primary = if right {
            a.1.total_cmp(&b.1)
        } else {
            b.1.total_cmp(&a.1)
        };
        primary.then(a.2.total_cmp(&b.2))
    });
    if let Some(hit) = strict.first() {
        return Some(hit.0);
    }

    // Vague pass: target whose facing edge's centre is nearest the focused edge's centre.
    let centre = |r: &Rect, a: usize| (hi(r, a) + lo(r, a)) / 2.0;
    let edge = bound(&strip, 0, right);
    let mid = centre(&strip, 1);
    rects
        .iter()
        .enumerate()
        .filter(|(_, r)| !same_rect(**r, from))
        .filter_map(|(i, r)| {
            let facing = bound(r, 0, !right);
            after(facing, edge).then(|| {
                let (d1, d2) = (facing - edge, centre(r, 1) - mid);
                (i, d1 * d1 + d2 * d2)
            })
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// Whether the keyboard opens by itself over chat or a sign.
fn osk_auto_opens(
    osk_open: bool,
    dismissed: bool,
    pad_in_use: bool,
    polls: u32,
    typing_screen: bool,
) -> bool {
    !osk_open && !dismissed && pad_in_use && polls >= 3 && typing_screen
}

impl MenuState {
    pub(crate) fn stop_craft(&mut self) {
        if let Some(craft) = &mut self.craft {
            craft.stop();
        }
    }

    /// Run `f` while setting `crate::INJECTING = true` so our own input hooks ignore synthetic events.
    pub(crate) fn with_injecting<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let _guard = crate::InjectGuard::enter();
        f(self)
    }

    pub(crate) fn inject_key_tap(
        &mut self,
        host: &mut dyn ClientHost,
        key: &str,
        mods: ClientModifiers,
    ) {
        self.with_injecting(|_| {
            let _ = host.inject_key(key, KeyAction::Press, mods);
            let _ = host.inject_key(key, KeyAction::Release, mods);
        });
    }

    pub(crate) fn inject_pointer_move(&mut self, host: &mut dyn ClientHost, at: (f32, f32)) {
        self.with_injecting(|_| {
            let _ = host.inject_pointer_move(at.0, at.1);
        });
        let cur = host.cursor();
        self.pos = Some((cur[0], cur[1]));
    }

    pub(crate) fn inject_pointer_button(
        &mut self,
        host: &mut dyn ClientHost,
        right: bool,
        pressed: bool,
        mods: ClientModifiers,
    ) {
        self.held[usize::from(right)] = pressed;
        let btn = if right { 1 } else { 0 };
        self.with_injecting(|_| {
            let _ = host.inject_pointer_button(btn, pressed, mods);
        });
    }

    pub(crate) fn inject_click(
        &mut self,
        host: &mut dyn ClientHost,
        at: (f32, f32),
        right: bool,
        mods: ClientModifiers,
    ) {
        self.inject_pointer_move(host, at);
        self.inject_pointer_button(host, right, true, mods);
        self.inject_pointer_button(host, right, false, mods);
    }

    pub(crate) fn inject_scroll(
        &mut self,
        host: &mut dyn ClientHost,
        at: (f32, f32),
        dx: f32,
        dy: f32,
    ) {
        self.armed = None;
        self.with_injecting(|_| {
            let _ = host.inject_scroll(at.0, at.1, dx, dy);
        });
    }

    pub(crate) fn show_os_pointer(&mut self, host: &mut dyn ClientHost, show: bool) {
        if self.os_hidden != show {
            return;
        }
        self.os_hidden = !show;
        let _ = host.set_os_cursor_hidden(!show);
    }

    /// Collect interactive targets on the open screen from `host.screen_targets().slots` and
    /// `host.screen_widgets().children()`.
    pub(crate) fn visible_targets(host: &mut dyn ClientHost) -> Vec<MenuTarget> {
        let mut out: Vec<MenuTarget> = host
            .screen_targets()
            .slots
            .into_iter()
            .filter(|r| r[2] > 0.0 && r[3] > 0.0)
            .map(|rect| MenuTarget {
                rect,
                is_slot: true,
            })
            .collect();
        if let Some(widgets) = host.screen_widgets() {
            for child in widgets.children() {
                if !child.visible || !child.is_active() {
                    continue;
                }
                let r = child.rect;
                if r[2] <= 0.0 || r[3] <= 0.0 {
                    continue;
                }
                if !out.iter().any(|t| same_rect(t.rect, r)) {
                    out.push(MenuTarget {
                        rect: r,
                        is_slot: false,
                    });
                }
            }
        }
        out
    }

    /// Whether vanilla Options -> Key Binds is currently waiting for a key press.
    fn engine_waiting_for_key(host: &mut dyn ClientHost) -> bool {
        if host.observed_screen_id().map(|s| s.id).as_deref() != Some("options") {
            return false;
        }
        let messages: Vec<mod_api::Text> = host
            .screen_widgets()
            .map(|w| {
                w.children()
                    .iter()
                    .filter(|c| c.visible)
                    .filter_map(|c| c.message.clone())
                    .collect()
            })
            .unwrap_or_default();
        messages.iter().any(|m| {
            let s = host.text_string(m);
            let t = s.trim();
            t.starts_with("> ") && t.ends_with(" <")
        })
    }

    fn pointer_first_target(host: &dyn ClientHost, targets: &[MenuTarget]) -> Option<MenuTarget> {
        // On inventory/creative screens, start on the player's selected hotbar slot if possible.
        if let Some(player) = host.local_player()
            && let Some(selected) = player.selected_slot(host)
            && let Some(menu) = player.container_menu(host)
            && let Some(boxes) = menu.slot_boxes(host)
        {
            let hotbar_start = match menu.kind(host).flatten().as_deref() {
                None => 36,
                _ => boxes.len().saturating_sub(9),
            };
            if let Some(Some(rect)) = boxes.get(hotbar_start + selected)
                && let Some(t) = targets.iter().find(|t| same_rect(t.rect, *rect)).copied()
            {
                return Some(t);
            }
        }
        targets
            .iter()
            .copied()
            .min_by_key(|t| (t.rect[1].round() as i32, t.rect[0].round() as i32))
            .or_else(|| targets.first().copied())
    }

    /// Walk engine focus onto `target_rect` via vanilla Tab / Shift+Tab injection, preferring
    /// the direction that crosses fewer partially clipped rows in any scroll area.
    pub(crate) fn focus_rect_by_tab(&mut self, host: &mut dyn ClientHost, target_rect: Rect) {
        let areas = host.screen_targets().scroll_areas;
        let targets = Self::visible_targets(host);
        let Some(want) = targets.iter().position(|t| same_rect(t.rect, target_rect)) else {
            return;
        };
        let clipped_in_scroll = |idx: usize| {
            let r = targets[idx].rect;
            areas.iter().any(|a| area_holds(a, r) && !area_shows(a, r))
        };
        let limit = targets.len() + 2;
        for _ in 0..limit {
            if host
                .screen_focus()
                .is_some_and(|f| same_rect(f.rect, target_rect))
            {
                break;
            }
            let mods = if let Some(cur_focus) = host.screen_focus()
                && let Some(cur) = targets
                    .iter()
                    .position(|t| same_rect(t.rect, cur_focus.rect))
            {
                let n = targets.len();
                let fwd = (want + n - cur) % n;
                let back = (cur + n - want) % n;
                let fwd_clipped = (1..fwd)
                    .filter(|&d| clipped_in_scroll((cur + d) % n))
                    .count();
                let back_clipped = (1..back)
                    .filter(|&d| clipped_in_scroll((cur + n - d) % n))
                    .count();
                if (back_clipped, back) < (fwd_clipped, fwd) {
                    ClientModifiers::new(1)
                } else {
                    ClientModifiers::default()
                }
            } else {
                ClientModifiers::new(1)
            };
            self.inject_key_tap(host, "key.keyboard.tab", mods);
        }
    }

    /// Land initial focus on a focus-mode menu through vanilla arrow/Tab injection.
    fn focus_initial(&mut self, host: &mut dyn ClientHost) {
        if host.screen_focus().is_some() {
            return;
        }
        self.focus_prompt_or_first(host);
    }

    fn focus_prompt_or_first(&mut self, host: &mut dyn ClientHost) {
        let screen_id = host.observed_screen_id().map(|s| s.id).unwrap_or_default();
        if is_prompt_screen(&screen_id) {
            let children = host
                .screen_widgets()
                .map(|w| w.children().to_vec())
                .unwrap_or_default();
            let find_role = |want: &[ScreenAction]| {
                children.iter().find_map(|c| {
                    if !c.visible || !c.is_active() {
                        return None;
                    }
                    let msg = c.message.as_ref()?;
                    let role = crate::actions::classify_action_text(host, msg)?;
                    want.contains(&role).then_some(c.rect)
                })
            };
            let preferred = find_role(&[ScreenAction::Cancel, ScreenAction::Back])
                .or_else(|| find_role(&[ScreenAction::Done]))
                .or_else(|| {
                    Self::visible_targets(host)
                        .into_iter()
                        .min_by_key(|t| (t.rect[1].round() as i32, t.rect[0].round() as i32))
                        .map(|t| t.rect)
                });
            if let Some(rect) = preferred {
                self.focus_rect_by_tab(host, rect);
                if host.screen_focus().is_some() {
                    return;
                }
            }
        }
        self.inject_key_tap(host, "key.keyboard.down", ClientModifiers::default());
        if host.screen_focus().is_none() {
            self.inject_key_tap(host, "key.keyboard.tab", ClientModifiers::default());
        }
    }

    fn over_target(host: &mut dyn ClientHost) -> bool {
        let cur = host.cursor();
        Self::visible_targets(host)
            .iter()
            .any(|t| rect_contains(t.rect, (cur[0], cur[1])))
    }

    fn glide_to(&mut self, host: &mut dyn ClientHost, to: (f32, f32)) {
        let cur = host.cursor();
        self.glide = Some(((cur[0], cur[1]), to, Instant::now()));
    }

    fn take_pointer(&mut self, host: &mut dyn ClientHost) {
        if self.pos.is_some() {
            return;
        }
        if !is_pointer_screen(host) {
            self.focus_initial(host);
            let cur = host.cursor();
            self.pos = Some((cur[0], cur[1]));
            return;
        }
        let targets = Self::visible_targets(host);
        let cur = host.cursor();
        let at = Self::pointer_first_target(host, &targets)
            .map_or((cur[0], cur[1]), |t| target_center(t.rect));
        self.inject_pointer_move(host, at);
    }

    fn recipe_book_showing(host: &dyn ClientHost) -> bool {
        host.observed_screen_id()
            .is_some_and(|s| s.id == "inventory")
            && host.recipe_book().is_some_and(|b| b.visible)
    }

    fn has_typing_screen(host: &dyn ClientHost) -> bool {
        if host.is_input_captured() {
            return true;
        }
        host.observed_screen_id().is_some_and(|s| {
            matches!(
                s.id.as_str(),
                "chat"
                    | "sign_editor"
                    | "book_edit"
                    | "options"
                    | "world_create"
                    | "world_edit"
                    | "add_server"
                    | "direct_connect"
                    | "command_block"
                    | "block_editor"
                    | "social"
                    | "debug_options"
                    | "dialog"
                    | "inventory"
                    | "creative"
                    | "mod"
            )
        })
    }

    fn chat_owns_keyboard(host: &dyn ClientHost) -> bool {
        host.observed_screen_id().map(|s| s.id).as_deref() == Some("chat")
    }

    fn enter_keeps_typing(host: &dyn ClientHost) -> bool {
        host.observed_screen_id()
            .is_some_and(|s| matches!(s.id.as_str(), "sign_editor" | "book_edit"))
    }

    pub(crate) fn open_keyboard(&mut self, host: &dyn ClientHost, settings: &PadSettings) {
        if gamepad::steam_keyboard(settings.keyboard)
            && std::process::Command::new("xdg-open")
                .arg("steam://open/keyboard")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .is_ok()
        {
            return;
        }
        self.osk = Some(Keyboard::new(Self::enter_keeps_typing(host)));
    }

    fn auto_keyboard(&mut self, host: &dyn ClientHost, settings: &PadSettings, in_use: bool) {
        let screen_id = host.observed_screen_id().map(|s| s.id);
        let sleeping = host
            .local_player()
            .and_then(|p| p.body(host))
            .and_then(|b| host.living(b.entity()))
            .and_then(|l| l.is_sleeping(host))
            .unwrap_or(false);
        let typing = match screen_id.as_deref() {
            Some("chat") => !sleeping,
            Some("sign_editor") => true,
            _ => false,
        };
        if osk_auto_opens(
            self.osk.is_some(),
            self.osk_dismissed,
            in_use,
            self.open_polls,
            typing,
        ) {
            self.osk_dismissed = true;
            self.open_keyboard(host, settings);
        }
    }

    fn osk_output(&mut self, host: &mut dyn ClientHost, out: osk::Output) {
        use osk::Output;
        let mut close_after = false;
        match out {
            Output::Text(text) => {
                self.with_injecting(|_| {
                    for ch in text.chars() {
                        let _ = host.inject_char(ch);
                    }
                });
            }
            Output::Backspace => {
                self.inject_key_tap(host, "key.keyboard.backspace", ClientModifiers::default());
            }
            Output::Done if Self::enter_keeps_typing(host) => {
                self.osk = None;
                self.osk_dismissed = true;
                let children = host
                    .screen_widgets()
                    .map(|w| w.children().to_vec())
                    .unwrap_or_default();
                let done = children.iter().find_map(|c| {
                    if !c.visible || !c.is_active() {
                        return None;
                    }
                    let msg = c.message.as_ref()?;
                    (crate::actions::classify_action_text(host, msg) == Some(ScreenAction::Done))
                        .then_some(c.rect)
                });
                if let Some(rect) = done {
                    self.inject_click(host, target_center(rect), false, ClientModifiers::default());
                } else {
                    let _ = host.close_screen();
                }
                return;
            }
            Output::Enter | Output::Done => {
                let keep = Self::enter_keeps_typing(host);
                let screen_id = host.observed_screen_id().map(|s| s.id).unwrap_or_default();
                if keep
                    || matches!(
                        screen_id.as_str(),
                        "chat"
                            | "command_block"
                            | "block_editor"
                            | "options"
                            | "world_create"
                            | "world_edit"
                            | "add_server"
                            | "direct_connect"
                            | "mod"
                    )
                {
                    self.inject_key_tap(host, "key.keyboard.enter", ClientModifiers::default());
                }
                close_after = !keep;
            }
            Output::Complete | Output::Previous | Output::Next => {
                if Self::chat_owns_keyboard(host) {
                    let key = match out {
                        Output::Complete => "key.keyboard.tab",
                        Output::Previous => "key.keyboard.up",
                        _ => "key.keyboard.down",
                    };
                    self.inject_key_tap(host, key, ClientModifiers::default());
                }
                return;
            }
            Output::Close => {
                self.osk = None;
                self.osk_dismissed = true;
                return;
            }
        }
        if close_after || !Self::has_typing_screen(host) {
            self.osk = None;
        }
    }

    /// Handle a controller button edge while a menu or overlay screen is open.
    pub(crate) fn button(
        &mut self,
        host: &mut dyn ClientHost,
        settings: &PadSettings,
        edges: &Edges,
        button: Button,
        down: bool,
    ) {
        if !down {
            match button {
                Button::LeftTrigger if self.trigger.is_some() => {
                    let pressed_a = self.trigger.take().is_some_and(|t| t.pressed_a);
                    if !pressed_a && Self::recipe_book_showing(host) {
                        self.tab_step(host, false);
                    }
                }
                Button::South if self.armed.is_some() => {
                    let armed = self.armed.take();
                    let focus_rect = host.screen_focus().map(|f| f.rect);
                    if armed_still_focused(armed, focus_rect) {
                        self.inject_key_tap(host, "key.keyboard.enter", ClientModifiers::default());
                    }
                }
                Button::South if self.held[0] => {
                    self.inject_pointer_button(host, false, false, ClientModifiers::default());
                }
                Button::West if self.held[1] => {
                    self.inject_pointer_button(host, true, false, ClientModifiers::default());
                }
                b if self.repeat.is_some_and(|r| r.0 == b) => {
                    self.repeat = None;
                }
                _ => {}
            }
            return;
        }

        if button == Button::South
            && let Some(trigger) = &mut self.trigger
        {
            trigger.pressed_a = true;
        }
        if !craft::direct_craft_takes_press(host, edges, self.craft.as_ref(), button) {
            self.stop_craft();
        }

        // Engine Key Binds row waiting for a key: only B / Start (Escape) act.
        if Self::engine_waiting_for_key(host) {
            if matches!(button, Button::East | Button::Start) {
                self.inject_key_tap(host, "key.keyboard.escape", ClientModifiers::default());
            }
            return;
        }

        if self.osk.is_some() && !Self::has_typing_screen(host) {
            self.osk = None;
        }
        let suggests = self.osk.is_some() && Self::chat_owns_keyboard(host);
        if let Some(keyboard) = self.osk.as_mut() {
            if let Some(out) = keyboard.button(button, suggests) {
                self.osk_output(host, out);
            }
            if matches!(
                button,
                Button::DPadUp | Button::DPadDown | Button::DPadLeft | Button::DPadRight
            ) {
                self.repeat = Some((button, Instant::now(), false));
            }
            return;
        }

        // B while editing a slider lets go of the slider without leaving the screen.
        if button == Button::East {
            if host.screen_focus().is_some_and(|f| f.slider_editing) {
                self.inject_key_tap(host, "key.keyboard.enter", ClientModifiers::default());
                return;
            }
            if host.mod_screen() == Some(crate::MOD_ID) && crate::settings_ui::release_slider_edit()
            {
                return;
            }
        }
        if button == Button::Start && host.mod_screen() == Some(crate::MOD_ID) {
            let _ = crate::settings_ui::release_slider_edit();
        }

        // Declared screen actions (Done / Back / Cancel / Apply / Options / Exit).
        let declared = crate::ACTIONS
            .lock()
            .ok()
            .and_then(|a| a.target_for_button(button));
        if let Some(declared) = declared {
            let focus_mode = !is_pointer_screen(host);
            if declared.action == ScreenAction::Exit {
                self.focus_rect_by_tab(host, declared.rect);
                let cur = host.cursor();
                self.pos = Some((cur[0], cur[1]));
            } else if let Some(id) = declared.id {
                let screen_before = host.observed_screen_id();
                let prev_focus = (focus_mode && declared.action == ScreenAction::Apply)
                    .then(|| host.screen_focus().map(|f| f.rect))
                    .flatten();
                // Press the resolved widget directly by identity (`ScreenWidgets::press`);
                // never fall back to clicking rectangle coordinates.
                if self.with_injecting(|_| host.screen_widgets().is_some_and(|w| w.press(id)))
                    && focus_mode
                {
                    let cur = host.cursor();
                    self.pos = Some((cur[0], cur[1]));
                }
                if let Some(prev) = prev_focus
                    && host.observed_screen_id() == screen_before
                    && Self::visible_targets(host)
                        .iter()
                        .any(|t| same_rect(t.rect, prev))
                {
                    self.focus_rect_by_tab(host, prev);
                    let cur = host.cursor();
                    self.pos = Some((cur[0], cur[1]));
                }
            }
            return;
        }

        let screen_id = host.observed_screen_id().map(|s| s.id).unwrap_or_default();
        let prompt = is_prompt_screen(&screen_id);
        if prompt
            && !matches!(
                button,
                Button::South
                    | Button::East
                    | Button::Start
                    | Button::DPadUp
                    | Button::DPadDown
                    | Button::DPadLeft
                    | Button::DPadRight
            )
        {
            return;
        }

        // Sign editor takes A directly to re-open the on-screen keyboard.
        if button == Button::South && !prompt && screen_id == "sign_editor" {
            self.open_keyboard(host, settings);
            return;
        }

        let focus_mode = !is_pointer_screen(host);
        if button == Button::South
            && focus_mode
            && host.screen_focus().is_none()
            && !Self::visible_targets(host).is_empty()
        {
            self.focus_initial(host);
            let cur = host.cursor();
            self.pos = Some((cur[0], cur[1]));
            return;
        }

        // LT + A on a hovered recipe: direct craft straight into the inventory.
        if button == Button::South
            && !prompt
            && edges.is_held(Button::LeftTrigger)
            && screen_id == "inventory"
        {
            self.take_pointer(host);
            if craft::direct_craft_start(host, settings, &mut self.craft) {
                return;
            }
        }

        let focus = host.screen_focus();
        let focusing = focus_mode && focus.is_some();
        let in_inventory = matches!(screen_id.as_str(), "inventory" | "creative");
        match button {
            Button::East | Button::Start => {
                self.inject_key_tap(host, "key.keyboard.escape", ClientModifiers::default());
            }
            Button::South if focusing => {
                let focus = focus.expect("focusing");
                if host.is_input_captured() {
                    self.open_keyboard(host, settings);
                } else if focus.slider_editing {
                    self.inject_key_tap(host, "key.keyboard.enter", ClientModifiers::default());
                } else {
                    self.armed = Some(focus.rect);
                }
            }
            Button::South | Button::West if is_pointer_screen(host) => {
                self.take_pointer(host);
                self.inject_pointer_button(
                    host,
                    button == Button::West,
                    true,
                    ClientModifiers::default(),
                );
                if button == Button::South && !focusing && host.is_input_captured() {
                    self.inject_pointer_button(host, false, false, ClientModifiers::default());
                    self.open_keyboard(host, settings);
                }
            }
            // Y in an inventory: Shift+left-click (quick move).
            Button::North if in_inventory => {
                self.take_pointer(host);
                self.inject_pointer_button(host, false, true, ClientModifiers::new(1));
                self.inject_pointer_button(host, false, false, ClientModifiers::new(1));
            }
            // Select / L3 in an inventory: throw one / whole stack (Q / Ctrl+Q).
            Button::Select | Button::LeftStick if in_inventory => {
                self.take_pointer(host);
                let mods = if button == Button::LeftStick {
                    ClientModifiers::new(2)
                } else {
                    ClientModifiers::default()
                };
                self.inject_key_tap(host, "key.keyboard.q", mods);
            }
            Button::DPadUp | Button::DPadDown | Button::DPadLeft | Button::DPadRight => {
                self.repeats = 0;
                self.step(host, button);
                self.repeat = Some((button, Instant::now(), false));
            }
            // Recipe book open: bumpers turn pages, LT waits for release (LT+A crafts), RT switches category.
            Button::LeftBumper | Button::RightBumper if Self::recipe_book_showing(host) => {
                self.recipe_book_page_step(host, button == Button::RightBumper);
            }
            Button::LeftTrigger if Self::recipe_book_showing(host) => {
                self.trigger = Some(HeldTrigger { pressed_a: false });
            }
            Button::RightTrigger if Self::recipe_book_showing(host) => {
                self.tab_step(host, true);
            }
            Button::LeftBumper | Button::RightBumper => {
                self.tab_step(host, button == Button::RightBumper);
            }
            _ => {}
        }
    }

    fn step(&mut self, host: &mut dyn ClientHost, button: Button) {
        if let Some(keyboard) = self.osk.as_mut() {
            keyboard.step(button);
            return;
        }
        if Self::engine_waiting_for_key(host) {
            return;
        }
        if !is_pointer_screen(host) && !Self::visible_targets(host).is_empty() {
            self.focus_step(host, button);
            return;
        }
        self.pointer_step(host, button);
    }

    fn focus_step(&mut self, host: &mut dyn ClientHost, button: Button) {
        let Some(focus) = host.screen_focus() else {
            self.focus_initial(host);
            let cur = host.cursor();
            self.pos = Some((cur[0], cur[1]));
            return;
        };
        if focus.slider_editing && matches!(button, Button::DPadLeft | Button::DPadRight) {
            let key = if button == Button::DPadLeft {
                "key.keyboard.left"
            } else {
                "key.keyboard.right"
            };
            let steps = gamepad::slider_step(self.repeats).round().max(1.0) as u32;
            for _ in 0..steps {
                self.inject_key_tap(host, key, ClientModifiers::default());
            }
            let cur = host.cursor();
            self.pos = Some((cur[0], cur[1]));
            return;
        }
        if host.is_input_captured() && matches!(button, Button::DPadLeft | Button::DPadRight) {
            let targets = Self::visible_targets(host);
            let rects: Vec<Rect> = targets.iter().map(|t| t.rect).collect();
            if let Some(i) = focus_step_horizontal(focus.rect, button == Button::DPadRight, &rects)
            {
                self.focus_rect_by_tab(host, targets[i].rect);
                if host.screen_focus().is_some_and(|f| f.slider_editing) {
                    self.inject_key_tap(host, "key.keyboard.enter", ClientModifiers::default());
                }
                let cur = host.cursor();
                self.pos = Some((cur[0], cur[1]));
            }
            return;
        }
        let key = match button {
            Button::DPadUp => "key.keyboard.up",
            Button::DPadDown => "key.keyboard.down",
            Button::DPadLeft => "key.keyboard.left",
            Button::DPadRight => "key.keyboard.right",
            _ => return,
        };
        self.inject_key_tap(host, key, ClientModifiers::default());
        let cur = host.cursor();
        self.pos = Some((cur[0], cur[1]));
    }

    fn pointer_step(&mut self, host: &mut dyn ClientHost, button: Button) {
        if self.pos.is_none() {
            self.take_pointer(host);
            return;
        }
        let cur = host.cursor();
        let cur_pt = (cur[0], cur[1]);
        if self.held[0] {
            let targets = Self::visible_targets(host);
            let centres: Vec<(f32, f32)> = targets
                .iter()
                .filter(|t| t.is_slot)
                .map(|t| target_center(t.rect))
                .collect();
            if snap::nearest(cur_pt, &centres, 0.5).is_some() {
                if let Some(i) = gamepad::focus_step(cur_pt, button, &centres)
                    && (self.repeats == 0
                        || !gamepad::repeat_crosses_slots(cur_pt, centres[i], true))
                {
                    self.inject_pointer_move(host, centres[i]);
                }
                return;
            }
            let (dx, dy) = match button {
                Button::DPadLeft => (-2.0, 0.0),
                Button::DPadRight => (2.0, 0.0),
                Button::DPadUp => (0.0, -2.0),
                _ => (0.0, 2.0),
            };
            self.inject_pointer_move(host, (cur_pt.0 + dx, cur_pt.1 + dy));
            return;
        }

        // Scrollable recipe/trade list inside a station screen (e.g. Stonecutter):
        // when at the top/bottom visible row inside a scroll area and more rows exist off-screen,
        // scroll one notch before letting the crosshair leave the area.
        let from = self.glide.map_or(cur_pt, |(_, to, _)| to);
        let snap = host.screen_targets();
        let targets = Self::visible_targets(host);
        if matches!(button, Button::DPadUp | Button::DPadDown)
            && host
                .observed_screen_id()
                .is_some_and(|s| s.id == "inventory")
            && let Some(area) = snap
                .scroll_areas
                .iter()
                .find(|a| rect_contains(a.rect, from))
        {
            let up = button == Button::DPadUp;
            let on_non_slot = targets
                .iter()
                .any(|t| !t.is_slot && rect_contains(t.rect, from));
            let has_further_in_area = targets.iter().any(|t| {
                !t.is_slot
                    && area_holds(area, t.rect)
                    && (target_center(t.rect).0 - from.0).abs() < 12.0
                    && if up {
                        target_center(t.rect).1 < from.1 - 1.0
                    } else {
                        target_center(t.rect).1 > from.1 + 1.0
                    }
            });
            if on_non_slot && !has_further_in_area {
                if up && area.can_scroll_up() {
                    self.glide = None;
                    self.inject_scroll(host, from, 0.0, 1.0);
                    return;
                }
                if !up && area.can_scroll_down() {
                    self.glide = None;
                    self.inject_scroll(host, from, 0.0, -1.0);
                    return;
                }
            }
        }

        let centres: Vec<(f32, f32)> = targets.iter().map(|t| target_center(t.rect)).collect();
        let Some(i) = gamepad::focus_step(from, button, &centres) else {
            return;
        };
        let on_slot = targets.iter().any(|t| {
            let c = target_center(t.rect);
            t.is_slot && (c.0 - from.0).abs() <= 0.5 && (c.1 - from.1).abs() <= 0.5
        });
        if self.repeats > 0
            && on_slot
            && gamepad::repeat_crosses_slots(from, centres[i], targets[i].is_slot)
        {
            return;
        }
        self.glide_to(host, centres[i]);
    }

    fn recipe_book_page_step(&mut self, host: &mut dyn ClientHost, forward: bool) {
        if self.held[0] || self.armed.is_some() {
            return;
        }
        let targets = Self::visible_targets(host);
        let mut arrows: Vec<Rect> = targets
            .iter()
            .filter(|t| {
                !t.is_slot && (t.rect[2] - 12.0).abs() < 0.5 && (t.rect[3] - 17.0).abs() < 0.5
            })
            .map(|t| t.rect)
            .collect();
        arrows.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let arrow = match arrows.as_slice() {
            [prev, next] => Some(if forward { *next } else { *prev }),
            [only] => {
                let min_x = targets
                    .iter()
                    .filter(|t| !t.is_slot)
                    .map(|t| t.rect[0])
                    .reduce(f32::min)
                    .unwrap_or(only[0]);
                let is_forward = only[0] > min_x + 60.0;
                (is_forward == forward).then_some(*only)
            }
            _ => None,
        };
        let Some(rect) = arrow else {
            return;
        };
        let back = self.pos;
        self.inject_click(host, target_center(rect), false, ClientModifiers::default());
        if let Some(at) = back {
            self.inject_pointer_move(host, at);
        }
    }

    fn tab_step(&mut self, host: &mut dyn ClientHost, next: bool) {
        if self.held[0] || self.armed.is_some() {
            return;
        }
        let screen_id = host.observed_screen_id().map(|s| s.id).unwrap_or_default();
        // Vanilla ServerSelectionList.OnlineServerEntry: Shift+Up/Down reorders saved servers.
        if screen_id == "multiplayer" {
            let key = if next {
                "key.keyboard.down"
            } else {
                "key.keyboard.up"
            };
            self.inject_key_tap(host, key, ClientModifiers::new(1));
            return;
        }
        // Vanilla TabNavigationBar (`CreateWorldScreen`, `StatsScreen`, `Realms`).
        if matches!(screen_id.as_str(), "world_create" | "stats") {
            let mut bits = primary_modifier().bits;
            if !next {
                bits |= 1;
            }
            self.inject_key_tap(host, "key.keyboard.tab", ClientModifiers::new(bits));
            return;
        }
        // Sunrise settings shell pages: PageDown / PageUp steps to the next or previous page.
        if screen_id == "options" {
            let key = if next {
                "key.keyboard.page.down"
            } else {
                "key.keyboard.page.up"
            };
            self.inject_key_tap(host, key, ClientModifiers::default());
        }
    }

    fn right_stick_scroll(
        &mut self,
        host: &mut dyn ClientHost,
        focus_mode: bool,
        [dx, dy]: [f32; 2],
    ) {
        let cur = host.cursor();
        if !focus_mode {
            self.inject_scroll(host, (cur[0], cur[1]), dx, dy);
            return;
        }
        let targets = host.screen_targets();
        let focus = host.screen_focus().map(|f| f.rect);
        let area = focus
            .and_then(|r| targets.scroll_areas.iter().find(|a| area_holds(a, r)))
            .or_else(|| targets.scroll_areas.first());
        if let Some(area) = area {
            let covered: Vec<Rect> = Self::visible_targets(host)
                .into_iter()
                .map(|t| t.rect)
                .collect();
            let at = gamepad::scroll_point(area.rect, &covered);
            self.inject_scroll(host, at, dx, dy);
        } else if host.observed_screen_id().map(|s| s.id).as_deref() == Some("chat") {
            self.inject_scroll(host, (cur[0], cur[1]), dx, dy);
        }
    }

    /// Once per frame in `render_frame_pre`.
    pub(crate) fn frame(
        &mut self,
        host: &mut dyn ClientHost,
        settings: &PadSettings,
        edges: &Edges,
        state: &PadState,
        in_use: bool,
    ) {
        self.frame_gen = self.frame_gen.wrapping_add(1);
        let now = Instant::now();
        let seconds = self
            .last_poll
            .map_or(0.0, |t| now.duration_since(t).as_secs_f32().min(0.05));
        self.last_poll = Some(now);

        let screen = host.observed_screen_id().map(|s| s.id);
        if screen != self.last_screen {
            let was_prompt = self.last_screen.as_deref().is_some_and(is_prompt_screen);
            let now_prompt = screen.as_deref().is_some_and(is_prompt_screen);
            if let Some(old) = self.last_screen.as_ref()
                && let Some(focus) = host.screen_focus()
            {
                self.remembered.insert(old.clone(), focus.rect);
            }
            if !was_prompt && now_prompt {
                // Entering an overlay prompt: preserve underlying screen's OSK and crosshair state.
                self.non_prompt_screen = self.last_screen.clone();
                self.prompt_osk_was_open = self.osk.take().is_some();
                if let Some((saved_screen, at)) = self.last_pointer_pos.clone()
                    && Some(&saved_screen) == self.last_screen.as_ref()
                {
                    self.prompt_crosshair = Some((saved_screen, at));
                }
            } else if was_prompt && !now_prompt {
                // Returning from an overlay prompt.
                if self.non_prompt_screen == screen && screen.is_some() {
                    self.osk_dismissed = !self.prompt_osk_was_open;
                } else {
                    self.osk = None;
                    self.osk_dismissed = false;
                    self.prompt_crosshair = None;
                }
                self.non_prompt_screen = None;
                self.prompt_osk_was_open = false;
            } else {
                self.osk = None;
                self.osk_dismissed = false;
                self.non_prompt_screen = None;
                self.prompt_osk_was_open = false;
                self.prompt_crosshair = None;
                self.last_pointer_pos = None;
            }
            self.last_screen = screen.clone();
            self.open_polls = 0;
            self.armed = None;
            self.trigger = None;
            self.anchors = None;
            self.pointer_layout = None;
            self.stop_craft();
        }

        let in_menu = screen.is_some() && settings.enabled;
        if !in_menu {
            self.open_polls = 0;
            self.pos = None;
            self.repeat = None;
            self.held = [false; 2];
            self.armed = None;
            self.trigger = None;
            self.anchors = None;
            self.pointer_layout = None;
            self.osk = None;
            self.osk_dismissed = false;
            self.non_prompt_screen = None;
            self.prompt_osk_was_open = false;
            self.last_pointer_pos = None;
            self.craft = None;
            self.prompt = None;
            self.prompt_restart = None;
            self.prompt_crosshair = None;
            self.show_os_pointer(host, true);
            return;
        }
        let screen_id = screen.unwrap_or_default();
        self.open_polls = self.open_polls.saturating_add(1);
        craft::direct_craft_poll(host, edges, &mut self.craft);

        if in_use && self.pos.is_none() && self.open_polls == 3 {
            self.take_pointer(host);
        }
        if !in_use {
            self.pos = None;
            self.prompt = is_prompt_screen(&screen_id).then_some(screen_id);
            self.show_os_pointer(host, true);
            return;
        }

        let focus_mode = !is_pointer_screen(host);
        let targets = if focus_mode {
            Self::visible_targets(host)
        } else {
            Vec::new()
        };
        let focusing = focus_mode && !targets.is_empty();
        let resizing = if !focus_mode {
            self.pointer_follow_resize(host, &screen_id)
        } else {
            false
        };
        self.prompt_frame(host, &screen_id, !targets.is_empty());

        if focusing || self.osk.is_some() {
            let dir = gamepad::stick_direction_held(
                gamepad::radial(state.left, settings.move_deadzone),
                STICK_STEP,
                self.stick,
            );
            if dir != self.stick {
                if let Some((b, ..)) = self.repeat
                    && Some(b) == self.stick
                {
                    self.repeat = None;
                }
                self.stick = dir;
                if let Some(button) = dir {
                    if self.pos.is_none() && self.osk.is_none() {
                        self.take_pointer(host);
                    } else {
                        self.repeats = 0;
                        self.step(host, button);
                    }
                    self.repeat = Some((button, now, false));
                }
            }
        } else {
            self.stick = None;
            let tuning = &snap::TUNING;
            let mut speed = seconds * settings.pointer_speed;
            if tuning.over_target_speed != 1.0 && Self::over_target(host) {
                speed *= tuning.over_target_speed;
            }
            let (dx, dy) = gamepad::cursor_delta(state.left, settings.move_deadzone, speed);
            if dx != 0.0 || dy != 0.0 {
                self.glide = None;
                self.take_pointer(host);
                let cur = host.cursor();
                let at = (cur[0], cur[1]);
                self.gesture.get_or_insert(at);
                self.inject_pointer_move(host, (at.0 + dx, at.1 + dy));
                self.moving = true;
            } else if self.moving {
                self.moving = false;
                let cur = host.cursor();
                let at = (cur[0], cur[1]);
                let start = self.gesture.take().unwrap_or(at);
                let centres: Vec<(f32, f32)> = Self::visible_targets(host)
                    .iter()
                    .map(|t| target_center(t.rect))
                    .collect();
                if let Some(i) = snap::settle(start, at, &centres, tuning) {
                    self.glide_to(host, centres[i]);
                }
            } else if let Some((from, to, since)) = self.glide {
                let elapsed = now.duration_since(since).as_secs_f32();
                self.inject_pointer_move(host, snap::glide(from, to, elapsed, tuning));
                if elapsed >= tuning.glide_seconds {
                    self.glide = None;
                }
            }
            if !resizing {
                self.follow_targets(host, &screen_id);
            }
            if !is_prompt_screen(&screen_id) && self.pos.is_some() && self.prompt_restart.is_none()
            {
                let cur = host.cursor();
                let at = self.glide.map_or((cur[0], cur[1]), |(_, to, _)| to);
                self.last_pointer_pos = Some((screen_id.clone(), at));
            }
        }

        // Right stick: OSK suggestion cycling or scroll.
        let suggests = self.osk.is_some() && Self::chat_owns_keyboard(host);
        let scroll = if let Some(keyboard) = self.osk.as_mut() {
            if let Some(out) = keyboard.stick(state.right[1], suggests) {
                self.osk_output(host, out);
            }
            [0.0, 0.0]
        } else {
            gamepad::radial(state.right, settings.look_deadzone)
        };
        self.wheel[0] += scroll[0] * settings.scroll_speed * seconds;
        self.wheel[1] += scroll[1] * settings.scroll_speed * seconds;
        if scroll == [0.0, 0.0] {
            self.wheel = [0.0, 0.0];
        }
        let lines = [self.wheel[0].trunc(), self.wheel[1].trunc()];
        if lines != [0.0, 0.0] {
            self.wheel[0] -= lines[0];
            self.wheel[1] -= lines[1];
            self.right_stick_scroll(host, focus_mode, [-lines[0], lines[1]]);
        }

        // Held D-pad / stick repeat.
        if let Some((button, since, repeating)) = self.repeat {
            let wait = if repeating {
                settings.repeat_interval
            } else {
                settings.repeat_delay
            };
            if now.duration_since(since).as_secs_f32() >= wait {
                self.repeat = Some((button, now, true));
                self.repeats = self.repeats.saturating_add(1);
                self.step(host, button);
            }
        }

        self.auto_keyboard(host, settings, in_use);
        self.show_os_pointer(host, self.pos.is_none());
    }

    fn prompt_frame(&mut self, host: &mut dyn ClientHost, screen_id: &str, has_targets: bool) {
        let prompt = is_prompt_screen(screen_id).then(|| screen_id.to_owned());
        if prompt != self.prompt {
            self.prompt = prompt;
            self.armed = None;
            self.prompt_restart = Some(self.frame_gen);
        }
        let Some(changed_at) = self.prompt_restart else {
            return;
        };
        if self.frame_gen <= changed_at + 1 {
            return;
        }
        self.prompt_restart = None;
        let focus_mode = !is_pointer_screen(host);
        if self.pos.is_some() && focus_mode && has_targets {
            self.focus_prompt_or_first(host);
        }
        if self.prompt.is_none()
            && let Some((saved_screen, at)) = self.prompt_crosshair.take()
            && saved_screen == screen_id
            && self.pos.is_some()
            && !focus_mode
        {
            self.glide = None;
            self.inject_pointer_move(host, at);
        }
    }

    fn pointer_follow_resize(&mut self, host: &mut dyn ClientHost, screen_id: &str) -> bool {
        let (Some([w, h]), Some(scale)) = (host.window_size(), host.gui_scale()) else {
            return false;
        };
        let s = scale.max(1) as f32;
        let size = ((w as f32 / s).ceil(), (h as f32 / s).ceil());
        let Some(mut layout) = self.pointer_layout.take().filter(|l| l.screen == screen_id) else {
            self.pointer_layout = Some(PointerLayout {
                screen: screen_id.to_owned(),
                size,
                rects: Self::visible_targets(host).iter().map(|t| t.rect).collect(),
                resized: None,
            });
            return false;
        };
        if size == layout.size {
            layout.resized = None;
            layout.rects = Self::visible_targets(host).iter().map(|t| t.rect).collect();
            self.pointer_layout = Some(layout);
            return false;
        }
        if layout.resized.is_none_or(|(seen, _)| seen != size) {
            layout.resized = Some((size, self.frame_gen));
        }
        if layout
            .resized
            .is_some_and(|(_, at)| self.frame_gen <= at + 1)
        {
            self.pointer_layout = Some(layout);
            return true;
        }
        let targets = Self::visible_targets(host);
        let rects: Vec<Rect> = targets.iter().map(|t| t.rect).collect();
        let (before, old) = (std::mem::take(&mut layout.rects), layout.size);
        self.anchors = None;
        if self.pos.is_some() && self.held == [false; 2] {
            let cur = host.cursor();
            let at = (cur[0], cur[1]);
            let on = before.iter().find(|r| {
                (r[0] + r[2] / 2.0 - at.0).abs() <= 0.5 && (r[1] + r[3] / 2.0 - at.1).abs() <= 0.5
            });
            let to = match on.and_then(|r| gamepad::refind_resized(*r, &before, &rects, old, size))
            {
                Some(i) => target_center(targets[i].rect),
                None => gamepad::rescaled(at, old, size),
            };
            self.glide = None;
            self.gesture = None;
            self.inject_pointer_move(host, to);
        }
        self.pointer_layout = Some(PointerLayout {
            screen: screen_id.to_owned(),
            size,
            rects,
            resized: None,
        });
        false
    }

    fn follow_targets(&mut self, host: &mut dyn ClientHost, screen_id: &str) {
        if self.held != [false; 2] {
            return;
        }
        let centres: Vec<(f32, f32)> = Self::visible_targets(host)
            .iter()
            .map(|t| target_center(t.rect))
            .collect();
        let before = self
            .anchors
            .replace((screen_id.to_owned(), centres.clone()))
            .filter(|(s, _)| s == screen_id);
        if self.pos.is_none() || self.moving || self.glide.is_some() {
            return;
        }
        let cur = host.cursor();
        if let Some((_, before)) = before
            && let Some(i) = snap::follow((cur[0], cur[1]), &before, &centres)
        {
            self.glide_to(host, centres[i]);
        }
    }

    pub(crate) fn cancel(&mut self, host: &mut dyn ClientHost, in_use: bool) {
        for right in [false, true] {
            if self.held[usize::from(right)] {
                self.inject_pointer_button(host, right, false, ClientModifiers::default());
            }
        }
        self.repeat = None;
        self.stick = None;
        self.wheel = [0.0; 2];
        self.moving = false;
        self.trigger = None;
        self.glide = None;
        self.gesture = None;
        self.armed = None;
        if !in_use {
            self.pos = None;
        }
    }

    /// Draw menu overlays in `screen_render_post`: OSK, slider-editing border, action glyphs,
    /// and pointer crosshair.
    pub(crate) fn draw(
        &self,
        canvas: &mut dyn GuiCanvas,
        host: &dyn ClientHost,
        screen_id: &str,
        actions: &mut ActionsState,
        in_use: bool,
        glyphs: Glyphs,
    ) {
        if let Some(keyboard) = &self.osk {
            let [_, h] = canvas.size();
            let at_top = host
                .screen_focus()
                .is_some_and(|f| f.rect[1] + f.rect[3] / 2.0 > h / 2.0)
                || screen_id == "chat";
            keyboard.draw(host, canvas, at_top, glyphs, screen_id == "chat");
            return;
        }
        let glyphs_on = in_use && self.pos.is_some();
        let focus_mode = !is_pointer_screen_readonly(screen_id);
        if !in_use {
            return;
        }
        let Some((x, y)) = self.pos else {
            return;
        };
        if focus_mode && let Some(focus) = host.screen_focus() {
            let mod_slider =
                host.mod_screen() == Some(crate::MOD_ID) && crate::settings_ui::is_holding_slider();
            if focus.slider_editing || mod_slider {
                // Crisp white border around the slider being adjusted with Left/Right.
                canvas_kit::stroke_rect(canvas, focus.rect, 0xFFFF_FFFF);
            }
            actions.draw(canvas, host, glyphs_on, true, glyphs);
            return;
        }
        actions.draw(canvas, host, glyphs_on, false, glyphs);
        pad_cursor::draw(canvas, (x, y));
    }

    /// `/pad status` `menu` block.
    pub(crate) fn status(
        &self,
        host: &mut dyn ClientHost,
        settings: &PadSettings,
        actions: &ActionsState,
        in_use: bool,
        glyphs: Glyphs,
    ) -> Value {
        let focus_mode = !is_pointer_screen(host);
        let focus = host.screen_focus();
        let cur = host.cursor();
        let targets = Self::visible_targets(host);
        let target_json =
            |t: &MenuTarget| json!({ "rect": t.rect, "kind": target_kind_str(t.is_slot) });
        let glyphs_on = in_use
            && self.osk.is_none()
            && self.pos.is_some()
            && host.observed_screen_id().is_some();
        let screen_key = host.observed_screen_id().map(|s| s.id).unwrap_or_default();
        let mod_slider =
            host.mod_screen() == Some(crate::MOD_ID) && crate::settings_ui::is_holding_slider();
        json!({
            "mode": if focus_mode { "focus" } else { "pointer" },
            "focus": focus.map(|f| json!({ "rect": f.rect, "slider_editing": f.slider_editing })),
            "holding_slider": focus.is_some_and(|f| f.slider_editing) || mod_slider,
            "pointer": self.pos.map(|_| [cur[0], cur[1]]),
            "keyboard": self.osk.is_some(),
            "crafting": self.craft.is_some(),
            "craft_hint": craft::direct_craft_usable(host, settings, in_use),
            "targets": targets.iter().map(target_json).collect::<Vec<_>>(),
            "actions": actions.status_actions(),
            "glyphs": actions.status_glyphs(host, glyphs_on, focus_mode, glyphs),
            "undeclared": actions.status_undeclared(host),
            "screen_key": screen_key,
            "remembered": self
                .remembered
                .iter()
                .map(|(k, r)| (k.clone(), json!(r)))
                .collect::<serde_json::Map<_, _>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_auto_opens_for_pad_on_typing_screen() {
        assert!(osk_auto_opens(false, false, true, 3, true));
        assert!(!osk_auto_opens(false, false, true, 2, true));
        assert!(!osk_auto_opens(false, false, false, 5, true));
        assert!(!osk_auto_opens(false, true, true, 5, true));
        assert!(!osk_auto_opens(true, false, true, 5, true));
        assert!(!osk_auto_opens(false, false, true, 5, false));
    }

    #[test]
    fn armed_button_activates_only_while_still_focused() {
        let rect = [10.0, 20.0, 100.0, 20.0];
        assert!(armed_still_focused(Some(rect), Some(rect)));
        let refound = [10.0, 20.000_002, 100.0, 20.0];
        assert!(armed_still_focused(Some(rect), Some(refound)));
        let moved = [10.0, 44.0, 100.0, 20.0];
        assert!(!armed_still_focused(Some(rect), Some(moved)));
        assert!(!armed_still_focused(Some(rect), None));
        assert!(!armed_still_focused(None, Some(rect)));
    }
}
