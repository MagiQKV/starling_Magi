//! The radial menu over play, drawn on `mod_api::GuiCanvas`: eight tiles on a ring, the selected
//! sector lit, a hub naming the selection, the pages as tabs along the top, and B's Cancel hint
//! at the lower right.

use crate::canvas_kit::{
    self, Clock, HintLook, HintRow, HudRoom, Plate, Stop, Strip, TabStrip, Tween, colour, faded,
    palette,
};
use crate::pad_glyph::{self, Glyph};
use crate::radial::{Page, PageName, Pages, RadialAction, SLOTS, Slot};
use mod_api::client::hud_layout::{Blend, PoseOp};
use mod_api::{ClientHost, GuiCanvas, ItemKey, ItemStack, Text};
use std::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_4, FRAC_PI_8, TAU};
use std::time::{Duration, Instant};

/// An action's picture from vanilla resources.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Sprite(&'static str),
    Item(&'static str),
}

pub fn page_label(host: &dyn ClientHost, page: &Page) -> String {
    match &page.name {
        PageName::Builtin(key) => canvas_kit::tr(host, key),
        PageName::Custom(name) => name.clone(),
    }
}

pub fn action_label(host: &dyn ClientHost, action: RadialAction) -> String {
    canvas_kit::tr(host, action.caption_key())
}

pub fn slot_caption(host: &dyn ClientHost, slot: &Slot) -> Option<String> {
    match slot {
        Slot::Empty => None,
        Slot::Action(action) => Some(action_label(host, *action)),
        Slot::Missing(_) => Some(canvas_kit::tr(host, MISSING)),
    }
}

pub const MISSING: &str = "sunrise.radial.missing";
pub const WHY_MISSING: &str = "sunrise.radial.why.missing";
pub const RELEASE_STICK: &str = "sunrise.radial.release_stick";
pub const NEXT: &str = "sunrise.radial.next";
pub const EMPTY: &str = "sunrise.radial.empty";

pub fn icon(action: RadialAction) -> Icon {
    match action {
        RadialAction::Inventory => Icon::Item("minecraft:chest"),
        RadialAction::Chat => Icon::Item("minecraft:writable_book"),
        RadialAction::Command => Icon::Item("minecraft:command_block"),
        RadialAction::Advancements => Icon::Sprite("advancements/challenge_frame_obtained"),
        RadialAction::TogglePerspective => Icon::Item("minecraft:spyglass"),
        RadialAction::SwapOffhand => Icon::Item("minecraft:shield"),
        RadialAction::Drop => Icon::Sprite("statistics/item_dropped"),
        RadialAction::PickItem => Icon::Sprite("statistics/item_picked_up"),
        RadialAction::Screenshot => Icon::Item("minecraft:painting"),
        RadialAction::ToggleGui => Icon::Item("minecraft:glass"),
        RadialAction::SmoothCamera => Icon::Item("minecraft:feather"),
        RadialAction::SocialInteractions => Icon::Sprite("toast/social_interactions"),
        RadialAction::HotbarPrevious => Icon::Sprite("spectator/scroll_left"),
        RadialAction::HotbarNext => Icon::Sprite("spectator/scroll_right"),
        RadialAction::Fullscreen => Icon::Item("minecraft:item_frame"),
        RadialAction::QuickActions => Icon::Sprite("icon/info"),
        RadialAction::DebugOverlay => Icon::Item("minecraft:debug_stick"),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    FirstPerson,
    ThirdPersonBack,
    ThirdPersonFront,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Toggles {
    pub view: View,
    pub hud_hidden: bool,
    pub cinematic: bool,
}

pub fn toggle_state(
    action: RadialAction,
    toggles: Toggles,
) -> Option<(&'static str, &'static str)> {
    const FIRST: &str = "sunrise.radial.state.first_person";
    const BACK: &str = "sunrise.radial.state.third_person_back";
    const FRONT: &str = "sunrise.radial.state.third_person_front";
    const SHOWN: &str = "sunrise.radial.state.shown";
    const HIDDEN: &str = "sunrise.radial.state.hidden";
    const ON: &str = "sunrise.radial.state.on";
    const OFF: &str = "sunrise.radial.state.off";
    match action {
        RadialAction::TogglePerspective => Some(match toggles.view {
            View::FirstPerson => (FIRST, BACK),
            View::ThirdPersonBack => (BACK, FRONT),
            View::ThirdPersonFront => (FRONT, FIRST),
        }),
        RadialAction::ToggleGui if toggles.hud_hidden => Some((HIDDEN, SHOWN)),
        RadialAction::ToggleGui => Some((SHOWN, HIDDEN)),
        RadialAction::SmoothCamera if toggles.cinematic => Some((ON, OFF)),
        RadialAction::SmoothCamera => Some((OFF, ON)),
        _ => None,
    }
}

// ---------------------------------------------------------------- scaling constants

pub const ROOMY_H: f32 = 150.0;
pub const TAB_H: f32 = 12.0;
pub const TAB_H_SMALL: f32 = 10.0;
pub const HEADER_TOP: f32 = 2.0;
pub const HEADER_GAP: f32 = 3.0;
pub const HOTBAR_RESERVE: f32 = 24.0;
pub const BOTTOM_GAP: f32 = 2.0;
pub const TILE_SHARE: f32 = 0.11;
pub const TILE_MIN: f32 = 18.0;
pub const TILE_MAX: f32 = 26.0;
pub const ICON: f32 = 16.0;
pub const BIG_ICON: f32 = 32.0;
pub const RADIUS_MAX: f32 = 64.0;
pub const SIDE_MARGIN: f32 = 4.0;
pub const BAND_MARGIN: f32 = 1.0;
pub const TILE_GAP: f32 = 2.0;
pub const HUB_GAP: f32 = 4.0;
pub const HUB_LINES: [(f32, usize); 3] = [(34.0, 3), (22.0, 2), (12.0, 1)];
pub const BIG_ICON_HUB: f32 = 40.0;
pub const ICON_LINES_MAX: usize = 2;
pub const ICON_TEXT_DROP: f32 = 6.0;
pub const ICON_GAP: f32 = 2.0;
pub const CHIP_TILE: f32 = 22.0;
pub const CHIP_GAP: f32 = 2.0;
pub const CHIP_H: f32 = 10.0;
pub const CHIP_PAD: f32 = 3.0;
pub const CHIP_MAX: f32 = 76.0;
pub const GROW: f32 = 1.0;
pub const LINE_H: f32 = 9.0;
pub const LINE_STEP: f32 = 10.0;
pub const HUB_TEXT_INSET: f32 = 2.0;
pub const HINT_GAP: f32 = 6.0;
pub const HINT_DROP: f32 = 0.75;
pub const HINT_PAD: f32 = 3.0;
pub const HINT_H: f32 = 14.0;
pub const GLYPH_GAP: f32 = 3.0;
pub const VIGNETTE_REACH: f32 = 40.0;
pub const TRACK_OUT: f32 = 3.0;
pub const SECTOR_INSET: f32 = 0.02;
pub const SECTOR_EDGE: f32 = 2.0;
pub const SLASH_REACH: f32 = 7.0;
pub const SLASH_W: f32 = 2.0;
pub const PIP: f32 = 3.0;
pub const MISSING_MARK: &str = "?";
pub const CHIP_BACKING: f32 = 0.8;

const VIGNETTE: [u8; 2] = [179, 134];
const VIGNETTE_MID: f32 = 0.6;
const TRACK: u32 = colour(0x22242E, 140);
const RIM: u32 = colour(0xFFFFFF, 64);
const HUB_FILL: u32 = colour(palette::PAGE, 209);
const HUB_RIM: u32 = colour(0xFFFFFF, 56);
const SECTOR: u32 = colour(palette::LIT, 140);
const SECTOR_HI: u32 = colour(palette::LIT_EDGE, 255);
const TILE_BACK: u32 = colour(0x000000, 184);
const INK: u32 = colour(palette::TEXT, 255);
const MUTED: u32 = colour(palette::BACKDROP_MUTED, 255);
const SLASH: u32 = colour(0xE05050, 255);
const PIP_COLOUR: u32 = colour(0xFFFFFF, 102);
const FLASH: u32 = colour(0xFFFFFF, 153);
const HOTBAR_VEIL: u32 = colour(palette::PAGE, 140);
const DIM: f32 = 0.3;
const WAITING_DIM: f32 = 0.55;
const SLOT_SPRITE: &str = "gamemode_switcher/slot";
const SELECTION_SPRITE: &str = "gamemode_switcher/selection";
const HOTBAR: [f32; 2] = [182.0, 22.0];

// ---------------------------------------------------------------- motion

const QUICK: [f32; 4] = sunrise_theme::QUICK.curve;
const MOVE: [f32; 4] = sunrise_theme::MOVE.curve;

pub const OPEN: Tween = Tween::new(Duration::from_millis(90), QUICK);
pub const OPEN_SCALE: f32 = 0.94;
pub const SELECT: Tween = Tween::new(Duration::from_millis(80), MOVE);
pub const SWEEP_FROM: f32 = 0.5;
pub const TURN: Tween = Tween::new(Duration::from_millis(160), MOVE);
pub const TURN_SLIDE: f32 = 8.0;
pub const TURN_FADE_PX: f32 = 12.0;
pub const COMMIT_FLASH: Tween = Tween::new(Duration::from_millis(100), QUICK);
pub const CLOSE: Tween = Tween::new(Duration::from_millis(80), QUICK);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    pub page: usize,
    pub selected: Option<usize>,
    pub waiting: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Look {
    shown_at: Option<Instant>,
    seen: Option<Seen>,
    sector: Option<(Option<usize>, Instant)>,
    turn: Option<(Instant, bool, usize)>,
    next_turn: Option<bool>,
    ran: Option<usize>,
    closing: Option<(Instant, Seen, Option<usize>)>,
}

impl Look {
    pub fn observe(&mut self, seen: Option<Seen>, now: Instant) {
        let Some(seen) = seen else {
            if let Some(last) = self.seen.take() {
                self.closing = Some((now, last, self.ran.take()));
            }
            self.shown_at = None;
            self.sector = None;
            self.turn = None;
            return;
        };
        let Some(last) = self.seen.replace(seen) else {
            *self = Self {
                shown_at: Some(now),
                seen: Some(seen),
                ..Self::default()
            };
            return;
        };
        if last.page != seen.page {
            self.sector = None;
            self.turn = Some((now, self.next_turn.take().unwrap_or(true), last.page));
        } else if last.selected != seen.selected && seen.selected.is_some() {
            self.sector = Some((last.selected, now));
        }
    }

    pub fn turned(&mut self, forward: bool) {
        self.next_turn = Some(forward);
    }

    pub fn cut(&mut self) {
        *self = Self::default();
    }

    pub fn ran(&mut self, slot: usize) {
        self.ran = Some(slot);
    }

    pub fn open(&self) -> bool {
        self.shown_at.is_some()
    }

    pub fn showing(&self, clock: Clock) -> Option<Seen> {
        if let Some(seen) = self.seen {
            return Some(seen);
        }
        let (at, seen, flash) = self.closing?;
        (!self.closed(clock, at, flash)).then_some(seen)
    }

    fn closed(&self, clock: Clock, at: Instant, flash: Option<usize>) -> bool {
        let start = if flash.is_some() {
            at + COMMIT_FLASH.duration
        } else {
            at
        };
        clock.still || (clock.now >= start && CLOSE.done(clock, start))
    }

    fn presence(&self, clock: Clock) -> (f32, f32) {
        if let Some(at) = self.shown_at {
            return (
                canvas_kit::fade(OPEN, clock, at),
                canvas_kit::scale_in(OPEN, clock, at, OPEN_SCALE),
            );
        }
        match self.closing {
            Some((at, _, Some(_))) => {
                let start = at + COMMIT_FLASH.duration;
                let alpha = if clock.now < start {
                    1.0
                } else {
                    canvas_kit::fade_out(CLOSE, clock, start)
                };
                (alpha, 1.0)
            }
            Some((at, _, None)) => (canvas_kit::fade_out(CLOSE, clock, at), 1.0),
            None => (1.0, 1.0),
        }
    }

    fn flash(&self, clock: Clock) -> Option<(usize, f32)> {
        let (at, _, slot) = self.closing?;
        Some((slot?, canvas_kit::flash(COMMIT_FLASH, clock, at)))
    }

    fn slide(&self, clock: Clock) -> f32 {
        self.turn.map_or(0.0, |(at, forward, _)| {
            let from = if forward { TURN_SLIDE } else { -TURN_SLIDE };
            canvas_kit::slide(TURN, clock, at, from)
        })
    }

    fn sector(&self, clock: Clock, selected: usize) -> (f32, f32) {
        let to = slot_angle(selected);
        match self.sector {
            Some((Some(from), at)) => (
                canvas_kit::turn(SELECT, clock, at, slot_angle(from), to),
                1.0,
            ),
            Some((None, at)) => (to, SELECT.lerp(clock, at, SWEEP_FROM, 1.0)),
            None => (to, 1.0),
        }
    }
}

pub fn slot_angle(slot: usize) -> f32 {
    slot as f32 * FRAC_PI_4
}

// ---------------------------------------------------------------- layout

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub w: f32,
    pub h: f32,
    pub roomy: bool,
    pub header_y: f32,
    pub tab_h: f32,
    pub top: f32,
    pub bottom: f32,
    pub cx: f32,
    pub cy: f32,
    pub tile: f32,
    pub r: f32,
    pub hub: f32,
    pub lines: usize,
    pub chips: bool,
    pub big_icon: bool,
    pub cancel: bool,
    fit: f32,
}

impl Layout {
    pub fn new(w: f32, h: f32, room: &HudRoom) -> Self {
        [
            (room.below_top(HEADER_TOP), room.bottom()),
            (HEADER_TOP, room.bottom()),
        ]
        .into_iter()
        .map(|(header_y, bottom)| Self::at(w, h, header_y, bottom))
        .find(|layout| layout.r <= layout.fit)
        .unwrap_or_else(|| Self::at(w, h, HEADER_TOP, h))
    }

    fn at(w: f32, h: f32, header_y: f32, room_bottom: f32) -> Self {
        let roomy = h >= ROOMY_H;
        let tab_h = if roomy { TAB_H } else { TAB_H_SMALL };
        let top = header_y + tab_h + HEADER_GAP;
        let reserve = if roomy {
            HOTBAR_RESERVE.max(h - room_bottom)
        } else {
            0.0
        };
        let bottom = h - reserve - BOTTOM_GAP;
        let tile = (TILE_SHARE * h).floor().clamp(TILE_MIN, TILE_MAX);
        let chips = tile >= CHIP_TILE;
        let (cx, cy) = ((w / 2.0).floor(), ((top + bottom) / 2.0).floor());
        let chip_room = if chips { CHIP_GAP + CHIP_H } else { 0.0 };
        let below = bottom - cy - chip_room;
        let above = cy - top;
        let fit = RADIUS_MAX
            .min(above.min(below) - tile / 2.0 - BAND_MARGIN)
            .min(w / 2.0 - tile / 2.0 - SIDE_MARGIN);
        let apart = ((tile + TILE_GAP) / (2.0 * FRAC_PI_8.sin())).ceil();
        let fit = fit.floor();
        let r = fit.max(apart);
        let hub = (r - tile / 2.0 - HUB_GAP).floor();
        let lines = HUB_LINES
            .iter()
            .find(|(at, _)| hub >= *at)
            .map_or(0, |(_, n)| *n);
        Self {
            w,
            h,
            roomy,
            header_y,
            tab_h,
            top,
            bottom,
            cx,
            cy,
            tile,
            r,
            hub,
            lines,
            chips,
            big_icon: hub >= BIG_ICON_HUB,
            cancel: roomy,
            fit,
        }
    }

    pub fn centre(&self, slot: usize) -> [f32; 2] {
        canvas_kit::on_circle([self.cx, self.cy], self.r, slot_angle(slot))
    }

    pub fn tile_rect(&self, slot: usize) -> [f32; 4] {
        let [x, y] = self.centre(slot);
        let t = self.tile;
        [(x - t / 2.0).round(), (y - t / 2.0).round(), t, t]
    }

    pub fn header(&self) -> [f32; 4] {
        [0.0, self.header_y, self.w, self.tab_h]
    }

    fn track(&self) -> [f32; 2] {
        [self.hub + 1.0, self.r + self.tile / 2.0 + TRACK_OUT]
    }

    pub fn chip(&self, slot: usize, text_w: f32) -> Option<[f32; 4]> {
        if !self.chips {
            return None;
        }
        let [x, y, t, _] = self.tile_rect(slot);
        let w = (text_w + 2.0 * CHIP_PAD).min(CHIP_MAX).ceil();
        let upper = matches!(slot, 7 | 0 | 1);
        let chip_y = if upper {
            y - GROW - CHIP_GAP - CHIP_H
        } else {
            y + t + GROW + CHIP_GAP
        };
        let chip_x = match slot {
            1..=3 => x - GROW,
            5..=7 => x + t + GROW - w,
            _ => (x + t / 2.0 - w / 2.0).floor(),
        };
        let rect = [chip_x, chip_y, w, CHIP_H];
        let clear = (0..SLOTS)
            .filter(|other| *other != slot)
            .all(|other| !overlaps(rect, grown(self.tile_rect(other), GROW)));
        let inside = rect[0] >= 0.0
            && rect[0] + rect[2] <= self.w
            && rect[1] >= self.header_y + self.tab_h
            && rect[1] + rect[3] <= self.bottom;
        (clear && inside && !meets_disc(rect, [self.cx, self.cy], self.hub)).then_some(rect)
    }

    pub fn hint(&self, w: f32, chips: &[[f32; 4]]) -> Option<[f32; 4]> {
        if !self.cancel {
            return None;
        }
        let x = (self.cx + self.r + self.tile / 2.0 + HINT_GAP).floor();
        let y = (self.cy + self.r * HINT_DROP).floor();
        let beside = [x, y, w, HINT_H];
        let corner = [self.w - SIDE_MARGIN - w, self.bottom - HINT_H, w, HINT_H];
        let clear = |rect: [f32; 4]| {
            rect[0] + rect[2] <= self.w - SIDE_MARGIN
                && (0..SLOTS).all(|slot| !overlaps(rect, grown(self.tile_rect(slot), GROW)))
                && chips.iter().all(|chip| !overlaps(rect, *chip))
        };
        [beside, corner].into_iter().find(|rect| clear(*rect))
    }
}

fn overlaps(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

fn grown([x, y, w, h]: [f32; 4], by: f32) -> [f32; 4] {
    [x - by, y - by, w + 2.0 * by, h + 2.0 * by]
}

fn meets_disc([x, y, w, h]: [f32; 4], [cx, cy]: [f32; 2], r: f32) -> bool {
    let nx = cx.clamp(x, x + w);
    let ny = cy.clamp(y, y + h);
    (nx - cx).powi(2) + (ny - cy).powi(2) < r * r
}

// ---------------------------------------------------------------- drawing

pub struct Dial<'a> {
    pub pages: &'a Pages,
    pub seen: Seen,
    pub available: [bool; SLOTS],
    pub why: [Option<&'static str>; SLOTS],
    pub toggles: Toggles,
    pub page_keys: [Option<Glyph>; 2],
    pub cancel: Glyph,
    pub backing: u8,
    pub room: &'a HudRoom,
}

fn draw_icon(
    canvas: &mut dyn GuiCanvas,
    item_key: &dyn Fn(&str) -> Option<ItemKey>,
    picture: Icon,
    [x, y, size]: [f32; 3],
    alpha: f32,
) {
    let tint = faded(0xFFFF_FFFF, alpha);
    match picture {
        Icon::Sprite(name) => {
            let _ = canvas.blit_sprite(name, [x, y, size, size], None, tint, Blend::Textured);
        }
        Icon::Item(id) => {
            if let Some(key) = item_key(id) {
                let stack = ItemStack::of(key);
                if (size - ICON).abs() < 1e-3 {
                    let _ = canvas.item_tinted(&stack, [x, y], 0, tint);
                } else {
                    let k = size / ICON;
                    let _ = canvas.scope(
                        &[PoseOp::Translate(x, y), PoseOp::Scale(k, k)],
                        None,
                        &mut |c| c.item_tinted(&stack, [0.0, 0.0], 0, tint),
                    );
                }
            }
        }
    }
}

pub fn draw_overlay(
    host: &dyn ClientHost,
    canvas: &mut dyn GuiCanvas,
    dial: &Dial,
    look: &Look,
    clock: Clock,
    item_key: &dyn Fn(&str) -> Option<ItemKey>,
) {
    let [w, h] = canvas.size();
    let lay = Layout::new(w, h, dial.room);
    let (alpha, scale) = look.presence(clock);
    if alpha <= 0.001 {
        return;
    }
    let page = dial.pages.page(dial.seen.page);
    let measure = |s: &str| canvas_kit::text_width(host, s);

    canvas_kit::scaled_about(canvas, lay.cx, lay.cy, scale, &mut |canvas| {
        if !lay.roomy {
            let [hw, hh] = HOTBAR;
            let hx = ((lay.w - hw) / 2.0).floor();
            let _ = canvas.fill([hx, lay.h - hh, hw, hh], faded(HOTBAR_VEIL, alpha));
        }
        draw_ring(canvas, &lay, dial, look, clock, alpha);
        let slide = look.slide(clock);
        let tile_alpha = alpha * (1.0 - slide.abs() / TURN_FADE_PX).clamp(0.0, 1.0);
        if slide.abs() > 1e-3 {
            let _ = canvas.scope(&[PoseOp::Translate(slide, 0.0)], None, &mut |canvas| {
                draw_tiles(
                    host, canvas, &lay, dial, page, look, clock, tile_alpha, &measure, item_key,
                );
                Ok(())
            });
        } else {
            draw_tiles(
                host, canvas, &lay, dial, page, look, clock, tile_alpha, &measure, item_key,
            );
        }
        draw_hub(host, canvas, &lay, dial, page, alpha, &measure, item_key);
        Ok(())
    });

    let _ = canvas.scope(&[], Some([0.0, 0.0, lay.w, lay.h]), &mut |canvas| {
        draw_header(host, canvas, &lay, dial, look, clock, alpha, &measure);
        draw_hint(host, canvas, &lay, dial, page, alpha, &measure);
        Ok(())
    });
}

fn draw_ring(
    canvas: &mut dyn GuiCanvas,
    lay: &Layout,
    dial: &Dial,
    look: &Look,
    clock: Clock,
    alpha: f32,
) {
    let centre = [lay.cx, lay.cy];
    let reach = lay.r + lay.tile + VIGNETTE_REACH;
    canvas_kit::fill_disc_gradient(
        canvas,
        centre,
        reach,
        &[
            Stop(0.0, faded(colour(palette::PAGE, VIGNETTE[0]), alpha)),
            Stop(
                VIGNETTE_MID,
                faded(colour(palette::PAGE, VIGNETTE[1]), alpha),
            ),
            Stop(1.0, colour(palette::PAGE, 0)),
        ],
    );
    let [r0, r1] = lay.track();
    canvas_kit::fill_arc(canvas, centre, [r0, r1], [0.0, TAU], faded(TRACK, alpha));
    canvas_kit::fill_arc(
        canvas,
        centre,
        [r1, r1 + 1.0],
        [0.0, TAU],
        faded(RIM, alpha),
    );
    if let Some(selected) = dial.seen.selected.filter(|_| !dial.seen.waiting) {
        let (angle, share) = look.sector(clock, selected);
        let half = (FRAC_PI_8 - SECTOR_INSET) * share;
        canvas_kit::fill_arc(
            canvas,
            centre,
            [r0, r1],
            [angle - half, angle + half],
            faded(SECTOR, alpha),
        );
        canvas_kit::fill_disc(canvas, centre, lay.hub, faded(HUB_FILL, alpha));
        canvas_kit::fill_arc(
            canvas,
            centre,
            [lay.hub - SECTOR_EDGE, lay.hub],
            [angle - half, angle + half],
            faded(SECTOR_HI, alpha),
        );
    } else {
        canvas_kit::fill_disc(canvas, centre, lay.hub, faded(HUB_FILL, alpha));
    }
    canvas_kit::fill_arc(
        canvas,
        centre,
        [lay.hub, lay.hub + 1.0],
        [0.0, TAU],
        faded(HUB_RIM, alpha),
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_tiles(
    host: &dyn ClientHost,
    canvas: &mut dyn GuiCanvas,
    lay: &Layout,
    dial: &Dial,
    page: &Page,
    look: &Look,
    clock: Clock,
    alpha: f32,
    measure: &dyn Fn(&str) -> f32,
    item_key: &dyn Fn(&str) -> Option<ItemKey>,
) {
    let flash = look.flash(clock);
    for slot in 0..SLOTS {
        let cell = page.slot(slot);
        let [cx, cy] = lay.centre(slot);
        if cell.is_empty() {
            let half = PIP / 2.0;
            let _ = canvas.fill(
                [(cx - half).round(), (cy - half).round(), PIP, PIP],
                faded(PIP_COLOUR, alpha),
            );
            continue;
        }
        let chosen = dial.seen.selected == Some(slot) && !dial.seen.waiting;
        let rect = if chosen {
            grown(lay.tile_rect(slot), GROW)
        } else {
            lay.tile_rect(slot)
        };
        let [x, y, t, _] = rect;
        let _ = canvas.fill([x, y, t, t], faded(TILE_BACK, alpha));
        let _ = canvas.blit_sprite(
            SLOT_SPRITE,
            [x, y, t, t],
            None,
            faded(0xFFFF_FFFF, alpha),
            Blend::Textured,
        );
        if chosen {
            let _ = canvas.blit_sprite(
                SELECTION_SPRITE,
                [x, y, t, t],
                None,
                faded(0xFFFF_FFFF, alpha),
                Blend::Textured,
            );
        }
        if let Some((_, strength)) = flash.filter(|(s, _)| *s == slot) {
            let _ = canvas.fill([x, y, t, t], faded(FLASH, strength * alpha));
        }
        let live = dial.available[slot];
        let mut dim = if live { 1.0 } else { DIM };
        if dial.seen.waiting {
            dim *= WAITING_DIM;
        }
        let icon_xy = [
            (x + (t - ICON) / 2.0).floor(),
            (y + (t - ICON) / 2.0).floor(),
        ];
        match cell {
            Slot::Action(action) => {
                draw_icon(
                    canvas,
                    item_key,
                    icon(*action),
                    [icon_xy[0], icon_xy[1], ICON],
                    dim * alpha,
                );
            }
            Slot::Missing(_) => {
                let mw = measure(MISSING_MARK);
                let mx = (x + (t - mw) / 2.0).floor();
                let my = (y + (t - LINE_H) / 2.0).ceil();
                let waiting = if dial.seen.waiting { WAITING_DIM } else { 1.0 };
                let _ = canvas.text(
                    &Text::literal(MISSING_MARK),
                    [mx, my],
                    faded(MUTED, waiting * alpha),
                    true,
                );
            }
            Slot::Empty => {}
        }
        if !live && !matches!(cell, Slot::Missing(_)) {
            let [sx, sy] = [x + t / 2.0, y + t / 2.0];
            let (r, k) = (SLASH_REACH, SLASH_W / 2.0 * FRAC_1_SQRT_2);
            let wait_a = if dial.seen.waiting { WAITING_DIM } else { 1.0 } * alpha;
            canvas_kit::fill_quad(
                canvas,
                [
                    [sx - r - k, sy + r - k],
                    [sx + r - k, sy - r - k],
                    [sx + r + k, sy - r + k],
                    [sx - r + k, sy + r + k],
                ],
                faded(SLASH, wait_a),
            );
        }
    }
    for (slot, text, rect) in chips(host, lay, dial, page, measure) {
        let lit = dial.seen.selected == Some(slot) && !dial.seen.waiting;
        draw_chip(canvas, rect, &text, lit, dial.backing, alpha, measure);
    }
}

fn chips(
    host: &dyn ClientHost,
    lay: &Layout,
    dial: &Dial,
    page: &Page,
    measure: &dyn Fn(&str) -> f32,
) -> Vec<(usize, String, [f32; 4])> {
    (0..SLOTS)
        .filter_map(|slot| {
            let Slot::Action(action) = page.slot(slot) else {
                return None;
            };
            let (now, _) = toggle_state(*action, dial.toggles)?;
            let translated = canvas_kit::tr(host, now);
            let text =
                canvas_kit::ellipsize(&translated, CHIP_MAX - 2.0 * CHIP_PAD, measure).into_owned();
            let rect = lay.chip(slot, measure(&text).ceil())?;
            Some((slot, text, rect))
        })
        .collect()
}

fn draw_chip(
    canvas: &mut dyn GuiCanvas,
    [x, y, w, h]: [f32; 4],
    text: &str,
    lit: bool,
    backing: u8,
    alpha: f32,
    measure: &dyn Fn(&str) -> f32,
) {
    let _ = canvas.fill([x, y, w, h], faded(colour(palette::PAGE, backing), alpha));
    let tw = measure(text).ceil();
    let tx = (x + (w - tw) / 2.0).floor();
    let _ = canvas.text(
        &Text::literal(text),
        [tx, y + 1.0],
        faded(if lit { INK } else { MUTED }, alpha),
        true,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_hub(
    host: &dyn ClientHost,
    canvas: &mut dyn GuiCanvas,
    lay: &Layout,
    dial: &Dial,
    page: &Page,
    alpha: f32,
    measure: &dyn Fn(&str) -> f32,
    item_key: &dyn Fn(&str) -> Option<ItemKey>,
) {
    let width = canvas_kit::chord(lay.hub, LINE_STEP + LINE_H / 2.0) - 2.0 * HUB_TEXT_INSET;
    let (lines, picture) = hub_lines(host, width, dial, page, measure);
    let lines: Vec<(String, u32)> = lines.into_iter().take(lay.lines).collect();
    let picture = picture.filter(|_| lay.big_icon && lines.len() <= ICON_LINES_MAX);
    if lines.is_empty() && picture.is_none() {
        return;
    }
    let text_h = lines.len() as f32 * LINE_STEP - (LINE_STEP - LINE_H);
    let middle = if picture.is_some() {
        lay.cy + ICON_TEXT_DROP
    } else {
        lay.cy
    };
    let mut y = (middle - text_h / 2.0).floor();
    if let Some((picture, dim)) = picture {
        draw_icon(
            canvas,
            item_key,
            picture,
            [lay.cx - BIG_ICON / 2.0, y - ICON_GAP - BIG_ICON, BIG_ICON],
            dim * alpha,
        );
    }
    for (text, color) in lines {
        let fitted =
            canvas_kit::fit_in_circle(&text, lay.hub, y - lay.cy, LINE_H, HUB_TEXT_INSET, measure);
        let tw = measure(&fitted).ceil();
        let _ = canvas.text(
            &Text::literal(fitted.as_ref()),
            [(lay.cx - tw / 2.0).floor(), y],
            faded(color, alpha),
            true,
        );
        y += LINE_STEP;
    }
}

fn hub_lines(
    host: &dyn ClientHost,
    width: f32,
    dial: &Dial,
    page: &Page,
    measure: &dyn Fn(&str) -> f32,
) -> (Vec<(String, u32)>, Option<(Icon, f32)>) {
    if dial.seen.waiting {
        let words = canvas_kit::tr(host, RELEASE_STICK);
        let lines = canvas_kit::wrap(&words, width, measure);
        return (lines.into_iter().map(|l| (l, INK)).collect(), None);
    }
    let Some(slot) = dial.seen.selected else {
        return (Vec::new(), None);
    };
    match page.slot(slot) {
        Slot::Empty => (vec![(canvas_kit::tr(host, EMPTY), MUTED)], None),
        Slot::Missing(id) => (
            vec![
                (canvas_kit::tr(host, MISSING), INK),
                (canvas_kit::tr(host, WHY_MISSING), MUTED),
                (id.clone(), MUTED),
            ],
            None,
        ),
        Slot::Action(action) => {
            let mut lines = vec![(action_label(host, *action), INK)];
            let live = dial.available[slot];
            if let Some(why) = dial.why[slot].filter(|_| !live) {
                let text = canvas_kit::tr(host, why);
                for line in canvas_kit::wrap(&text, width, measure) {
                    lines.push((line, MUTED));
                }
            } else if let Some((now, next)) = toggle_state(*action, dial.toggles) {
                lines.push((canvas_kit::tr(host, now), MUTED));
                let next_word = canvas_kit::tr(host, next);
                lines.push((canvas_kit::tr_args(host, NEXT, &[&next_word]), MUTED));
            }
            (lines, Some((icon(*action), if live { 1.0 } else { DIM })))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_header(
    host: &dyn ClientHost,
    canvas: &mut dyn GuiCanvas,
    lay: &Layout,
    dial: &Dial,
    look: &Look,
    clock: Clock,
    alpha: f32,
    measure: &dyn Fn(&str) -> f32,
) {
    let pages = dial.pages;
    let names: Vec<String> = (0..pages.len())
        .map(|i| page_label(host, pages.page(i)))
        .collect();
    let [_, y, w, h] = lay.header();
    let paged = names.len() > 1;
    let keys = if paged { dial.page_keys } else { [None, None] };
    let key_w = keys.map(|k| k.map_or(0.0, |g| pad_glyph::width(g) + GLYPH_GAP));
    let side = SIDE_MARGIN + key_w[0].max(key_w[1]);
    let room = (w - 2.0 * side).max(0.0);
    let width = canvas_kit::tab_span(&names, measure).min(room);
    let left = ((w - width) / 2.0).floor();
    let right = left + width;
    let text_y = y + ((h - LINE_H + 1.0) / 2.0).floor();
    let scroll = look.turn.map_or(0.0, |(at, _, from)| {
        let distance = canvas_kit::tab_distance(&names, from, dial.seen.page, measure);
        canvas_kit::slide(TURN, clock, at, distance)
    });
    let area = [left, y, width, h];
    let mut strip = canvas_kit::tab_strip(&names, dial.seen.page, area, scroll, measure);
    if let TabStrip::Collapsed(folded) = &mut strip {
        (folded.has_prev, folded.has_next) = (paged, paged);
    }
    canvas_kit::draw_tabs(canvas, &strip, alpha, measure);
    if let Some(back) = keys[0] {
        pad_glyph::draw(canvas, back, left - key_w[0] + 1.0, text_y, alpha);
    }
    if let Some(on) = keys[1] {
        pad_glyph::draw(canvas, on, right + GLYPH_GAP + 1.0, text_y, alpha);
    }
    if let TabStrip::Collapsed(Strip {
        arrows: [[before, _], [after, _]],
        ..
    }) = strip
    {
        let n = names.len();
        let page = dial.seen.page;
        if keys[0].is_some() {
            let room = before - GLYPH_GAP - left;
            let name = canvas_kit::ellipsize(&names[(page + n - 1) % n], room, measure);
            let _ = canvas.text(
                &Text::literal(name.as_ref()),
                [left, text_y],
                faded(MUTED, alpha),
                true,
            );
        }
        if keys[1].is_some() {
            let start = after + measure("›") + GLYPH_GAP;
            let name = canvas_kit::ellipsize(&names[(page + 1) % n], right - start, measure);
            let nw = measure(&name).ceil();
            let _ = canvas.text(
                &Text::literal(name.as_ref()),
                [right - nw, text_y],
                faded(MUTED, alpha),
                true,
            );
        }
    }
}

fn draw_hint(
    host: &dyn ClientHost,
    canvas: &mut dyn GuiCanvas,
    lay: &Layout,
    dial: &Dial,
    page: &Page,
    alpha: f32,
    measure: &dyn Fn(&str) -> f32,
) {
    let look = HintLook {
        color: MUTED,
        shadow: true,
        ..canvas_kit::NOTICE_LOOK
    };
    let row = HintRow::new(
        [dial.cancel],
        canvas_kit::tr_or(host, "gui.cancel", "Cancel"),
    );
    let w = (HINT_PAD + row.measure(&look, measure) + HINT_PAD).ceil();
    let chips: Vec<[f32; 4]> = chips(host, lay, dial, page, measure)
        .into_iter()
        .map(|c| c.2)
        .collect();
    let Some([x, y, w, h]) = lay.hint(w, &chips) else {
        return;
    };
    canvas_kit::draw_plate(canvas, Plate::Notice, [x, y, w, h], alpha);
    let ty = y + ((h - LINE_H + 1.0) / 2.0).floor();
    canvas_kit::draw_hint(canvas, &row, &look, x + HINT_PAD, ty, alpha, measure);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scaling_rule_gives_exact_layout_geometry() {
        let full = Layout::new(427.0, 240.0, &HudRoom::empty(427.0, 240.0));
        assert!(full.roomy && full.chips && full.cancel && full.big_icon);
        assert_eq!((full.tab_h, full.tile, full.r), (12.0, 26.0, 64.0));
        assert_eq!(full.lines, 3);
        let quarter = Layout::new(320.0, 180.0, &HudRoom::empty(320.0, 180.0));
        assert_eq!(quarter.tile, 19.0);
        assert!(quarter.roomy && !quarter.chips);
        let small = Layout::new(213.0, 120.0, &HudRoom::empty(213.0, 120.0));
        assert!(!small.roomy && !small.cancel && !small.chips);
        assert_eq!((small.tab_h, small.tile), (10.0, 18.0));
        assert_eq!(small.lines, 2);
    }

    #[test]
    fn perspective_cycles_through_its_three_views() {
        let t = |view| {
            toggle_state(
                RadialAction::TogglePerspective,
                Toggles {
                    view,
                    ..Toggles::default()
                },
            )
        };
        assert_eq!(
            t(View::FirstPerson).unwrap().1,
            t(View::ThirdPersonBack).unwrap().0
        );
        assert_eq!(
            t(View::ThirdPersonBack).unwrap().1,
            t(View::ThirdPersonFront).unwrap().0
        );
        assert_eq!(
            t(View::ThirdPersonFront).unwrap().1,
            t(View::FirstPerson).unwrap().0
        );
        assert_eq!(toggle_state(RadialAction::Chat, Toggles::default()), None);
    }

    #[test]
    fn the_look_follows_open_selection_turn_and_close() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut look = Look::default();
        let seen = |selected| {
            Some(Seen {
                page: 0,
                selected,
                waiting: false,
            })
        };
        look.observe(seen(None), t0);
        assert!(look.open());
        let (alpha, scale) = look.presence(Clock::new(t0 + ms(45), false));
        assert!(alpha < 1.0 && (OPEN_SCALE..1.0).contains(&scale));
        look.observe(seen(Some(2)), t0 + ms(100));
        let (angle, share) = look.sector(Clock::new(t0 + ms(100), false), 2);
        assert_eq!((angle, share), (slot_angle(2), SWEEP_FROM));
        look.observe(seen(Some(3)), t0 + ms(200));
        let (angle, _) = look.sector(Clock::new(t0 + ms(200), false), 3);
        assert_eq!(angle, slot_angle(2));
        let (angle, _) = look.sector(Clock::new(t0 + ms(400), false), 3);
        assert!((angle - slot_angle(3)).abs() < 1e-4);
        look.turned(false);
        look.observe(
            Some(Seen {
                page: 1,
                selected: None,
                waiting: false,
            }),
            t0 + ms(500),
        );
        assert_eq!(look.slide(Clock::new(t0 + ms(500), false)), -TURN_SLIDE);
        assert_eq!(look.slide(Clock::new(t0 + ms(1000), false)), 0.0);
        look.observe(
            Some(Seen {
                page: 1,
                selected: Some(5),
                waiting: false,
            }),
            t0 + ms(600),
        );
        look.ran(5);
        look.observe(None, t0 + ms(700));
        assert!(!look.open());
        let at = |n| Clock::new(t0 + ms(n), false);
        assert_eq!(look.flash(at(700)), Some((5, 1.0)));
        assert_eq!(look.showing(at(750)).unwrap().selected, Some(5));
        assert_eq!(look.presence(at(790)).0, 1.0);
    }
}
