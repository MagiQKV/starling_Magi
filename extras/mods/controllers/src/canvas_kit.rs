//! Self-contained GUI drawing kit for `sunrise_controllers`, built strictly on
//! `mod_api::GuiCanvas`, `mod_api::ClientHost`, and `sunrise_theme`.
//!
//! Provides motion tweens, text fitting (ellipsize / wrap / circle chords), plates,
//! hint rows, curved radial shapes via `GuiCanvas::triangles`, rounded panels, tab strips,
//! and HUD clearance rooms read from `ClientHost::hud_layer_bounds`.

use crate::pad_glyph::{self, Glyph};
use mod_api::client::hud_layout::PoseOp;
use mod_api::{ClientHost, GuiCanvas, GuiDrawError, GuiVertex, Text};
use std::borrow::Cow;
use std::f32::consts::{PI, TAU};
use std::time::{Duration, Instant};

/// Straight-alpha ARGB (`0xAARRGGBB`) from RGB (`0x00RRGGBB`) and alpha byte.
pub const fn colour(rgb: u32, alpha: u8) -> u32 {
    ((alpha as u32) << 24) | (rgb & 0x00FF_FFFF)
}

/// Straight-alpha ARGB (`0xAARRGGBB`) from components.
pub const fn argb(r: u8, g: u8, b: u8, a: u8) -> u32 {
    ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

/// `argb` with its alpha multiplied by `factor` (0..=1).
pub fn faded(c: u32, factor: f32) -> u32 {
    let alpha = ((c >> 24) as f32 * factor.clamp(0.0, 1.0)).round() as u32;
    (c & 0x00FF_FFFF) | ((alpha & 0xFF) << 24)
}

/// Overlay colour palette matching Sunrise's design system (`sunrise_theme`).
pub mod palette {
    pub const PAGE: u32 = 0x0D0E13;
    pub const RAISED: u32 = 0x1A1C24;
    pub const HOVER: u32 = 0x262936;
    pub const BORDER: u32 = 0x35394A;
    pub const LIT: u32 = 0x7656FA;
    pub const LIT_EDGE: u32 = 0x9C84FF;
    pub const TEXT: u32 = 0xF2F3F7;
    pub const TEXT_WHITE: u32 = 0xFFFF_FFFF;
    pub const ACCENT_FILL: u32 = LIT;
    pub const TEXT_AMBER: u32 = 0xFFFF_D27D;
    pub const ON_ACCENT: u32 = 0xFFFFFF;
    pub const BACKDROP_MUTED: u32 = 0xB8BCCB;
}

/// Translate `key` through `host`, falling back to `key` when missing.
pub fn tr(host: &dyn ClientHost, key: &str) -> String {
    host.translate(key).unwrap_or_else(|| key.to_owned())
}

/// Translate `key` through `host`, falling back to `english` when missing.
pub fn tr_or(host: &dyn ClientHost, key: &str, english: &str) -> String {
    host.translate(key).unwrap_or_else(|| english.to_owned())
}

/// Translate `key` with formatted `%s` arguments through `host`.
pub fn tr_args(host: &dyn ClientHost, key: &str, args: &[&str]) -> String {
    let text = Text::translate(key, args.iter().map(|s| Text::literal(*s)).collect());
    host.text_string(&text)
}

/// Measure a plain text string in GUI pixels through `host`.
pub fn text_width(host: &dyn ClientHost, s: &str) -> f32 {
    host.text_width(&Text::literal(s)) as f32
}

// ---------------------------------------------------------------- motion

/// The time a frame shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    pub now: Instant,
    pub still: bool,
}

impl Clock {
    pub fn live() -> Self {
        Self::new(Instant::now(), false)
    }

    pub fn new(now: Instant, still: bool) -> Self {
        Self { now, still }
    }

    pub fn since(self, since: Instant) -> Duration {
        self.now.saturating_duration_since(since)
    }
}

/// A duration and a CSS `cubic-bezier` easing curve.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tween {
    pub duration: Duration,
    pub curve: [f32; 4],
}

impl Tween {
    pub const fn new(duration: Duration, curve: [f32; 4]) -> Self {
        Self { duration, curve }
    }

    pub fn linear(self, clock: Clock, since: Instant) -> f32 {
        if clock.still || self.duration.is_zero() {
            return 1.0;
        }
        (clock.since(since).as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0)
    }

    pub fn progress(self, clock: Clock, since: Instant) -> f32 {
        bezier(self.curve, self.linear(clock, since))
    }

    pub fn done(self, clock: Clock, since: Instant) -> bool {
        self.linear(clock, since) >= 1.0
    }

    pub fn lerp(self, clock: Clock, since: Instant, from: f32, to: f32) -> f32 {
        from + (to - from) * self.progress(clock, since)
    }
}

pub fn bezier([x1, y1, x2, y2]: [f32; 4], t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t == 0.0 || t == 1.0 {
        return t;
    }
    let at = |a: f32, b: f32, s: f32| {
        let u = 1.0 - s;
        3.0 * u * u * s * a + 3.0 * u * s * s * b + s * s * s
    };
    let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
    for _ in 0..24 {
        let mid = (lo + hi) / 2.0;
        if at(x1, x2, mid) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    at(y1, y2, (lo + hi) / 2.0)
}

pub fn fade(tween: Tween, clock: Clock, since: Instant) -> f32 {
    tween.progress(clock, since)
}

pub fn fade_out(tween: Tween, clock: Clock, since: Instant) -> f32 {
    1.0 - tween.progress(clock, since)
}

pub fn scale_in(tween: Tween, clock: Clock, since: Instant, from: f32) -> f32 {
    tween.lerp(clock, since, from, 1.0)
}

pub fn slide(tween: Tween, clock: Clock, since: Instant, distance: f32) -> f32 {
    tween.lerp(clock, since, distance, 0.0)
}

pub fn flash(tween: Tween, clock: Clock, since: Instant) -> f32 {
    1.0 - tween.linear(clock, since)
}

pub fn turn(tween: Tween, clock: Clock, since: Instant, from: f32, to: f32) -> f32 {
    let delta = (to - from + PI).rem_euclid(TAU) - PI;
    from + delta * tween.progress(clock, since)
}

// ---------------------------------------------------------------- text fitting

pub const ELLIPSIS: &str = "...";

/// `text` if it fits in `width` GUI px, else its longest prefix that fits with `...`.
pub fn ellipsize<'a>(text: &'a str, width: f32, measure: &dyn Fn(&str) -> f32) -> Cow<'a, str> {
    if measure(text) <= width {
        return Cow::Borrowed(text);
    }
    let mut out = String::new();
    for c in text.chars() {
        out.push(c);
        out.push_str(ELLIPSIS);
        let wide = measure(&out) > width;
        out.truncate(out.len() - ELLIPSIS.len());
        if wide {
            out.pop();
            break;
        }
    }
    Cow::Owned(format!("{}{ELLIPSIS}", out.trim_end()))
}

/// `text`'s words in lines no wider than `max` by `measure`, broken between words.
pub fn wrap(text: &str, max: f32, measure: &dyn Fn(&str) -> f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let longer = if line.is_empty() {
            word.to_owned()
        } else {
            format!("{line} {word}")
        };
        if measure(&longer) > max && !line.is_empty() {
            lines.push(std::mem::replace(&mut line, word.to_owned()));
        } else {
            line = longer;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// Chord width of a circle of radius `r` at offset `dy` from its centre.
pub fn chord(r: f32, dy: f32) -> f32 {
    2.0 * (r * r - dy * dy).max(0.0).sqrt()
}

pub fn room_in_circle(r: f32, top: f32, height: f32) -> f32 {
    chord(r, top.abs().max((top + height).abs()))
}

pub fn fit_in_circle<'a>(
    text: &'a str,
    r: f32,
    top: f32,
    height: f32,
    inset: f32,
    measure: &dyn Fn(&str) -> f32,
) -> Cow<'a, str> {
    let room = (room_in_circle(r, top, height) - 2.0 * inset).max(0.0);
    ellipsize(text, room, measure)
}

// ---------------------------------------------------------------- plates

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plate {
    Notice,
    Backing { alpha: u8 },
}

impl Plate {
    pub fn fill(self) -> u32 {
        match self {
            Self::Notice => 0xD200_0000,
            Self::Backing { alpha } => u32::from(alpha) << 24,
        }
    }

    pub fn edge(self) -> Option<u32> {
        match self {
            Self::Notice => Some(0x5AFF_FFFF),
            Self::Backing { .. } => None,
        }
    }
}

pub fn draw_plate(canvas: &mut dyn GuiCanvas, plate: Plate, [x, y, w, h]: [f32; 4], alpha: f32) {
    let _: Result<(), GuiDrawError> = (|| {
        canvas.fill([x, y, w, h], faded(plate.fill(), alpha))?;
        if let Some(edge) = plate.edge() {
            let edge = faded(edge, alpha);
            for rect in [
                [x, y, w, 1.0],
                [x, y + h - 1.0, w, 1.0],
                [x, y, 1.0, h],
                [x + w - 1.0, y, 1.0, h],
            ] {
                canvas.fill(rect, edge)?;
            }
        }
        Ok(())
    })();
}

// ---------------------------------------------------------------- hint rows

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HintSide {
    Leading,
    Trailing,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HintLook {
    pub color: u32,
    pub shadow: bool,
    pub gap: f32,
    pub between: f32,
    pub side: HintSide,
}

pub const GUIDE_LOOK: HintLook = HintLook {
    color: 0xFFFF_FFFF,
    shadow: true,
    gap: 3.0,
    between: 1.0,
    side: HintSide::Leading,
};

pub const NOTICE_LOOK: HintLook = HintLook {
    color: argb(200, 200, 200, 255),
    shadow: false,
    gap: 5.0,
    between: 1.0,
    side: HintSide::Leading,
};

pub const HINT_PAD: f32 = 3.0;
pub const HINT_LINE_DROP: f32 = 1.0;

#[derive(Clone, Debug, PartialEq)]
pub struct HintRow {
    pub glyphs: Vec<Glyph>,
    pub caption: String,
}

impl HintRow {
    pub fn new(glyphs: impl IntoIterator<Item = Glyph>, caption: impl Into<String>) -> Self {
        Self {
            glyphs: glyphs.into_iter().collect(),
            caption: caption.into(),
        }
    }

    pub fn glyphs_width(&self, look: &HintLook) -> f32 {
        let art: f32 = self.glyphs.iter().map(|&g| pad_glyph::width(g)).sum();
        art + look.between * self.glyphs.len().saturating_sub(1) as f32
    }

    fn gap(&self, look: &HintLook) -> f32 {
        if self.glyphs.is_empty() || self.caption.is_empty() {
            0.0
        } else {
            look.gap
        }
    }

    pub fn measure(&self, look: &HintLook, measure: &dyn Fn(&str) -> f32) -> f32 {
        self.glyphs_width(look) + self.gap(look) + measure(&self.caption)
    }

    pub fn fitted(&self, look: &HintLook, width: f32, measure: &dyn Fn(&str) -> f32) -> HintRow {
        let room = width - self.glyphs_width(look) - self.gap(look);
        HintRow {
            glyphs: self.glyphs.clone(),
            caption: ellipsize(&self.caption, room, measure).into_owned(),
        }
    }

    pub fn text(&self) -> String {
        let labels = self.glyphs.iter().map(|g| g.label());
        labels
            .chain((!self.caption.is_empty()).then_some(self.caption.as_str()))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

pub fn draw_hint(
    canvas: &mut dyn GuiCanvas,
    row: &HintRow,
    look: &HintLook,
    x: f32,
    y: f32,
    alpha: f32,
    measure: &dyn Fn(&str) -> f32,
) -> f32 {
    let caption = measure(&row.caption);
    let (glyphs_x, caption_x) = match look.side {
        HintSide::Leading => (x, x + row.glyphs_width(look) + row.gap(look)),
        HintSide::Trailing => (x + caption + row.gap(look), x),
    };
    let mut gx = glyphs_x + 1.0;
    for &glyph in &row.glyphs {
        pad_glyph::draw(canvas, glyph, gx, y, alpha);
        gx += pad_glyph::width(glyph) + look.between;
    }
    if !row.caption.is_empty() {
        let _ = canvas.text(
            &Text::literal(&row.caption),
            [caption_x, y],
            faded(look.color, alpha),
            look.shadow,
        );
    }
    row.measure(look, measure)
}

pub fn plated_width(row: &HintRow, look: &HintLook, measure: &dyn Fn(&str) -> f32) -> f32 {
    row.measure(look, measure) + HINT_PAD
}

#[allow(clippy::too_many_arguments)]
pub fn draw_plated(
    canvas: &mut dyn GuiCanvas,
    row: &HintRow,
    look: &HintLook,
    plate: Plate,
    area @ [x, y, w, _]: [f32; 4],
    alpha: f32,
    measure: &dyn Fn(&str) -> f32,
) {
    draw_plate(canvas, plate, area, alpha);
    let left = match look.side {
        HintSide::Leading => x,
        HintSide::Trailing => x + w - row.measure(look, measure),
    };
    draw_hint(canvas, row, look, left, y + HINT_LINE_DROP, alpha, measure);
}

// ---------------------------------------------------------------- shapes

pub const ARC_STEP: f32 = 4.0;
pub const MAX_SEGMENTS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stop(pub f32, pub u32);

pub fn arc_segments(span: f32, radius: f32) -> usize {
    let length = span.abs() * radius.max(0.0);
    ((length / ARC_STEP).ceil() as usize).clamp(1, MAX_SEGMENTS)
}

pub fn snap_radius(radius: f32) -> f32 {
    radius.round().max(0.0)
}

/// Point `radius` GUI px from `centre` at `angle` (radians clockwise from up).
pub fn on_circle([cx, cy]: [f32; 2], radius: f32, angle: f32) -> [f32; 2] {
    [cx + radius * angle.sin(), cy - radius * angle.cos()]
}

pub fn fill_quad(canvas: &mut dyn GuiCanvas, p: [[f32; 2]; 4], argb_color: u32) {
    let v = |pos| GuiVertex {
        pos,
        argb: argb_color,
    };
    let tris = [[v(p[0]), v(p[1]), v(p[2])], [v(p[0]), v(p[2]), v(p[3])]];
    let _ = canvas.triangles(&tris);
}

pub fn fill_arc(
    canvas: &mut dyn GuiCanvas,
    centre: [f32; 2],
    [r0, r1]: [f32; 2],
    [a0, a1]: [f32; 2],
    color: u32,
) {
    arc_shaded(
        canvas,
        centre,
        [snap_radius(r0), snap_radius(r1)],
        [a0, a1],
        [color, color],
    );
}

fn arc_shaded(
    canvas: &mut dyn GuiCanvas,
    centre: [f32; 2],
    [r0, r1]: [f32; 2],
    [a0, a1]: [f32; 2],
    [inner, outer]: [u32; 2],
) {
    if r1 <= r0 || a1 == a0 {
        return;
    }
    let n = arc_segments(a1 - a0, r1);
    let mut tris = Vec::with_capacity(if r0 <= 0.0 { n } else { n * 2 });
    let at = |i: usize| a0 + (a1 - a0) * i as f32 / n as f32;
    for i in 0..n {
        let (b0, b1) = (at(i), at(i + 1));
        let (o0, o1) = (on_circle(centre, r1, b0), on_circle(centre, r1, b1));
        if r0 <= 0.0 {
            tris.push([
                GuiVertex {
                    pos: centre,
                    argb: inner,
                },
                GuiVertex {
                    pos: o0,
                    argb: outer,
                },
                GuiVertex {
                    pos: o1,
                    argb: outer,
                },
            ]);
        } else {
            let (i0, i1) = (on_circle(centre, r0, b0), on_circle(centre, r0, b1));
            let vi0 = GuiVertex {
                pos: i0,
                argb: inner,
            };
            let vo0 = GuiVertex {
                pos: o0,
                argb: outer,
            };
            let vo1 = GuiVertex {
                pos: o1,
                argb: outer,
            };
            let vi1 = GuiVertex {
                pos: i1,
                argb: inner,
            };
            tris.push([vi0, vo0, vo1]);
            tris.push([vi0, vo1, vi1]);
        }
    }
    let _ = canvas.triangles(&tris);
}

pub fn fill_disc(canvas: &mut dyn GuiCanvas, centre: [f32; 2], radius: f32, color: u32) {
    fill_arc(canvas, centre, [0.0, radius], [0.0, TAU], color);
}

pub fn fill_disc_gradient(
    canvas: &mut dyn GuiCanvas,
    centre: [f32; 2],
    radius: f32,
    stops: &[Stop],
) {
    let (Some(first), Some(last)) = (stops.first(), stops.last()) else {
        return;
    };
    let radius = snap_radius(radius);
    let mut bands = Vec::with_capacity(stops.len() + 2);
    if first.0 > 0.0 {
        bands.push(Stop(0.0, first.1));
    }
    bands.extend(stops.iter().map(|s| Stop(s.0.clamp(0.0, 1.0), s.1)));
    if last.0 < 1.0 {
        bands.push(Stop(1.0, last.1));
    }
    for pair in bands.windows(2) {
        let (r0, r1) = (
            snap_radius(pair[0].0 * radius),
            snap_radius(pair[1].0 * radius),
        );
        arc_shaded(canvas, centre, [r0, r1], [0.0, TAU], [pair[0].1, pair[1].1]);
    }
}

/// Fill a rectangle with rounded corners (via `fill` + corner quarter-discs).
pub fn fill_rounded(canvas: &mut dyn GuiCanvas, [x, y, w, h]: [f32; 4], radius: f32, color: u32) {
    let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
    if r <= 0.5 {
        let _ = canvas.fill([x, y, w, h], color);
        return;
    }
    let _ = canvas.fill([x + r, y, w - 2.0 * r, h], color);
    let _ = canvas.fill([x, y + r, r, h - 2.0 * r], color);
    let _ = canvas.fill([x + w - r, y + r, r, h - 2.0 * r], color);
    let half_pi = std::f32::consts::FRAC_PI_2;
    fill_arc(canvas, [x + w - r, y + r], [0.0, r], [0.0, half_pi], color);
    fill_arc(
        canvas,
        [x + w - r, y + h - r],
        [0.0, r],
        [half_pi, PI],
        color,
    );
    fill_arc(
        canvas,
        [x + r, y + h - r],
        [0.0, r],
        [PI, 3.0 * half_pi],
        color,
    );
    fill_arc(
        canvas,
        [x + r, y + r],
        [0.0, r],
        [3.0 * half_pi, TAU],
        color,
    );
}

/// Draw a 1 GUI-px border around `[x, y, w, h]`.
pub fn stroke_rect(canvas: &mut dyn GuiCanvas, [x, y, w, h]: [f32; 4], color: u32) {
    let _: Result<(), GuiDrawError> = (|| {
        canvas.fill([x, y, w, 1.0], color)?;
        canvas.fill([x, y + h - 1.0, w, 1.0], color)?;
        canvas.fill([x, y, 1.0, h], color)?;
        canvas.fill([x + w - 1.0, y, 1.0, h], color)?;
        Ok(())
    })();
}

// ---------------------------------------------------------------- tab strips

pub const TAB_PIP: [f32; 2] = [3.0, 2.0];
pub const TAB_PIP_STEP: f32 = 5.0;
pub const TAB_ARROW_GAP: f32 = 4.0;
pub const TAB_PAD: f32 = 10.0;
pub const TAB_MIN: f32 = 34.0;
pub const TAB_MAX: f32 = 64.0;
pub const TAB_GAP: f32 = 2.0;
pub const TAB_FADE: [f32; 5] = [1.0, 0.7, 0.35, 0.15, 0.1];
const TAB_LINE: f32 = 8.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Strip {
    pub area: [f32; 4],
    pub selected: usize,
    pub label: String,
    pub label_area: [f32; 4],
    pub arrows: [[f32; 2]; 2],
    pub has_prev: bool,
    pub has_next: bool,
    pub pips: Vec<([f32; 4], bool)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tab {
    pub index: usize,
    pub area: [f32; 4],
    pub label: String,
    pub alpha: f32,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TabRow {
    pub area: [f32; 4],
    pub tabs: Vec<Tab>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TabStrip {
    Tabs(TabRow),
    Collapsed(Strip),
}

pub fn tab_width(text: &str, measure: &dyn Fn(&str) -> f32) -> f32 {
    (measure(text).ceil() + TAB_PAD).clamp(TAB_MIN, TAB_MAX)
}

fn tab_middle(widths: &[f32], index: usize) -> f32 {
    widths[..index].iter().map(|w| w + TAB_GAP).sum::<f32>() + widths[index] / 2.0
}

pub fn tab_distance(
    names: &[String],
    from: usize,
    to: usize,
    measure: &dyn Fn(&str) -> f32,
) -> f32 {
    let widths: Vec<f32> = names.iter().map(|n| tab_width(n, measure)).collect();
    match (widths.get(from), widths.get(to)) {
        (Some(_), Some(_)) => tab_middle(&widths, to) - tab_middle(&widths, from),
        _ => 0.0,
    }
}

pub fn tab_span(names: &[String], measure: &dyn Fn(&str) -> f32) -> f32 {
    let widths: Vec<f32> = names.iter().map(|n| tab_width(n, measure)).collect();
    let total = widths.iter().sum::<f32>() + TAB_GAP * widths.len().saturating_sub(1) as f32;
    (0..widths.len())
        .map(|i| {
            let mid = tab_middle(&widths, i);
            2.0 * mid.max(total - mid)
        })
        .fold(0.0, f32::max)
        .ceil()
}

pub fn collapsed_strip(
    names: &[String],
    selected: usize,
    area: [f32; 4],
    measure: &dyn Fn(&str) -> f32,
) -> Strip {
    let [x, y, w, h] = area;
    let n = names.len();
    let selected = selected.min(n.saturating_sub(1));
    let text_y = y + ((h - TAB_LINE) / 2.0).floor();
    let centre = x + w / 2.0;
    let arrow_w = measure("‹").max(measure("›"));
    let room = (w - 2.0 * (arrow_w + TAB_ARROW_GAP)).max(0.0);
    let name = names.get(selected).map_or("", String::as_str);
    let label = ellipsize(name, room, measure).into_owned();
    let label_w = measure(&label).ceil();
    let left = (centre - label_w / 2.0).floor();
    let arrows = [
        [left - TAB_ARROW_GAP - arrow_w, text_y],
        [left + label_w + TAB_ARROW_GAP, text_y],
    ];
    let fit = (((w - TAB_PIP[0]) / TAB_PIP_STEP).floor() as usize + 1).min(n);
    let first = selected.saturating_sub(fit / 2).min(n - fit.min(n));
    let pips_x = (centre - (fit as f32 * TAB_PIP_STEP - (TAB_PIP_STEP - TAB_PIP[0])) / 2.0).floor();
    let pips = (0..fit)
        .map(|i| {
            let px = pips_x + i as f32 * TAB_PIP_STEP;
            (
                [px, y + h + 1.0, TAB_PIP[0], TAB_PIP[1]],
                first + i == selected,
            )
        })
        .collect();
    Strip {
        area,
        selected,
        label,
        label_area: [left, y, label_w, h],
        arrows,
        has_prev: selected > 0,
        has_next: selected + 1 < n,
        pips,
    }
}

pub fn tab_strip(
    names: &[String],
    selected: usize,
    area: [f32; 4],
    scroll: f32,
    measure: &dyn Fn(&str) -> f32,
) -> TabStrip {
    let [x, y, w, h] = area;
    let selected = selected.min(names.len().saturating_sub(1));
    let widths: Vec<f32> = names.iter().map(|n| tab_width(n, measure)).collect();
    let Some(&own) = widths.get(selected) else {
        return TabStrip::Tabs(TabRow {
            area,
            tabs: Vec::new(),
        });
    };
    if names.len() > 1 && w < own + 2.0 * (TAB_MIN + TAB_GAP) {
        return TabStrip::Collapsed(collapsed_strip(names, selected, area, measure));
    }
    let centre = x + w / 2.0;
    let mut lefts = vec![0.0; names.len()];
    lefts[selected] = (centre - own / 2.0).floor() + scroll;
    for i in (0..selected).rev() {
        lefts[i] = lefts[i + 1] - TAB_GAP - widths[i];
    }
    for i in selected + 1..names.len() {
        lefts[i] = lefts[i - 1] + widths[i - 1] + TAB_GAP;
    }
    let tabs = names
        .iter()
        .enumerate()
        .filter(|(i, _)| lefts[*i] < x + w && lefts[*i] + widths[*i] > x)
        .map(|(i, name)| Tab {
            index: i,
            area: [lefts[i], y, widths[i], h],
            label: ellipsize(name, widths[i] - TAB_PAD, measure).into_owned(),
            alpha: TAB_FADE[i.abs_diff(selected).min(TAB_FADE.len() - 1)],
            selected: i == selected,
        })
        .collect();
    TabStrip::Tabs(TabRow { area, tabs })
}

pub fn draw_tabs(
    canvas: &mut dyn GuiCanvas,
    strip: &TabStrip,
    alpha: f32,
    measure: &dyn Fn(&str) -> f32,
) {
    match strip {
        TabStrip::Collapsed(s) => {
            let [lx, ly, ..] = s.label_area;
            let text_y = ly + ((s.area[3] - TAB_LINE) / 2.0).floor();
            let _ = canvas.text(
                &Text::literal(&s.label),
                [lx, text_y],
                faded(0xFFFF_FFFF, alpha),
                true,
            );
            let lit = [s.has_prev, s.has_next];
            for (([ax, ay], arrow), on) in s.arrows.into_iter().zip(["‹", "›"]).zip(lit) {
                let c = if on {
                    colour(palette::BACKDROP_MUTED, 255)
                } else {
                    colour(palette::BACKDROP_MUTED, 77)
                };
                let _ = canvas.text(&Text::literal(arrow), [ax, ay], faded(c, alpha), true);
            }
            for (pip, on) in &s.pips {
                let c = if *on {
                    colour(0xFFFFFF, 255)
                } else {
                    colour(0xFFFFFF, 89)
                };
                let _ = canvas.fill(*pip, faded(c, alpha));
            }
        }
        TabStrip::Tabs(row) => {
            let _ = canvas.scope(&[], Some(row.area), &mut |canvas| {
                for tab in &row.tabs {
                    let [tx, ty, tw, th] = tab.area;
                    let a = alpha * if tab.selected { 1.0 } else { tab.alpha };
                    let (fill, text) = if tab.selected {
                        (colour(0xFFFFFF, 242), colour(palette::PAGE, 255))
                    } else {
                        (
                            colour(palette::PAGE, 191),
                            colour(palette::BACKDROP_MUTED, 255),
                        )
                    };
                    let _ = canvas.fill([tx, ty, tw, th], faded(fill, a));
                    let label_w = measure(&tab.label).ceil();
                    let lx = (tx + (tw - label_w) / 2.0).floor();
                    let ly = ty + ((th - TAB_LINE) / 2.0).floor();
                    let _ = canvas.text(
                        &Text::literal(&tab.label),
                        [lx, ly],
                        faded(text, a),
                        !tab.selected,
                    );
                }
                Ok(())
            });
        }
    }
}

/// Draw a `GuiCanvas` callback scaled by `scale` about `(cx, cy)`.
pub fn scaled_about(
    canvas: &mut dyn GuiCanvas,
    cx: f32,
    cy: f32,
    scale: f32,
    draw: &mut dyn FnMut(&mut dyn GuiCanvas) -> Result<(), GuiDrawError>,
) {
    if (scale - 1.0).abs() < 1e-4 {
        let _ = draw(canvas);
    } else {
        let _ = canvas.scope(
            &[
                PoseOp::Translate(cx, cy),
                PoseOp::Scale(scale, scale),
                PoseOp::Translate(-cx, -cy),
            ],
            None,
            draw,
        );
    }
}

// ---------------------------------------------------------------- HUD clearance room

/// Vertical space the HUD's top (boss bars) and bottom (status rows) keep clear.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HudRoom {
    pub width: f32,
    pub height: f32,
    top: f32,
    bottom: f32,
}

impl HudRoom {
    pub fn empty(width: f32, height: f32) -> Self {
        Self {
            width,
            height,
            top: 0.0,
            bottom: height,
        }
    }

    /// Build clearance from live `ClientHost::hud_layer_bounds` during the HUD pass.
    pub fn from_host(host: &dyn ClientHost, width: f32, height: f32) -> Self {
        let mut top = 0.0_f32;
        if let Ok(Some(boss)) = host.hud_layer_bounds("minecraft:boss_overlay") {
            top = top.max(boss[1] + boss[3]);
        }
        let mut bottom = height;
        for layer in [
            "minecraft:hotbar",
            "minecraft:contextual_info_bar_background",
            "minecraft:player_health",
            "minecraft:armor_level",
            "minecraft:food_level",
            "minecraft:vehicle_health",
            "minecraft:air_level",
        ] {
            if let Ok(Some(rect)) = host.hud_layer_bounds(layer)
                && rect[3] > 0.0
            {
                bottom = bottom.min(rect[1]);
            }
        }
        Self {
            width,
            height,
            top,
            bottom,
        }
    }

    pub fn with_boss_bars(mut self, bottom_y: f32) -> Self {
        self.top = self.top.max(bottom_y);
        self
    }

    pub fn with_status_top(mut self, top_y: f32) -> Self {
        self.bottom = self.bottom.min(top_y);
        self
    }

    pub fn top(&self) -> f32 {
        self.top
    }

    pub fn bottom(&self) -> f32 {
        self.bottom
    }

    /// At least `margin` below the top obstacles (or `margin` from top if none).
    pub fn below_top(&self, margin: f32) -> f32 {
        if self.top > 0.0 {
            self.top + margin
        } else {
            margin
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bezier_matches_sunrise_theme_curves() {
        for motion in sunrise_theme::MOTION {
            for i in 0..=20 {
                let t = i as f32 / 20.0;
                assert_eq!(bezier(motion.curve, t), motion.ease(t));
            }
        }
    }

    #[test]
    fn ellipsize_and_wrap_and_chord_work() {
        let m = |s: &str| s.chars().count() as f32 * 6.0;
        assert_eq!(ellipsize("Jump", 100.0, &m), "Jump");
        let cut = ellipsize("Release to Shoot", 42.0, &m);
        assert!(cut.ends_with(ELLIPSIS) && m(&cut) <= 42.0);
        assert_eq!(chord(5.0, 3.0), 8.0);
        assert_eq!(
            wrap("This server needs each player's own account", 60.0, &m).join(" "),
            "This server needs each player's own account"
        );
    }

    #[test]
    fn faded_scales_only_alpha_channel() {
        assert_eq!(faded(0xFF12_3456, 0.5), 0x8012_3456);
        assert_eq!(faded(0xFF12_3456, 0.0), 0x0012_3456);
    }
}
