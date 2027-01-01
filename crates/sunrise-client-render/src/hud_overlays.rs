//! The `Hud` overlays laid out as [`GuiDraw`] calls like
//! [`crate::hud_layout`]: status effect icons (`extractEffects`), titles and
//! the action bar (`extractTitle`, `extractOverlayMessage` and the title
//! timers of `Hud.tick`), the selected item name (`extractSelectedItemName`
//! and its `toolHighlightTimer`), boss bars (`BossHealthOverlay`), the jump
//! bar (`JumpableVehicleBar`), the scoreboard sidebar, item decorations
//! (`GuiGraphicsExtractor.itemDecorations`), the camera overlays, the
//! sleep overlay and the subtitles (`SubtitleOverlay`).
use crate::{
    font::Font,
    hud::{HudAtlas, HudBatch},
    hud_layout::{Blend, GuiDraw, PoseOp, color_from_float, fill, multiply, white, width},
    text::{Style, Text},
};
use std::{borrow::Cow, cmp::Ordering};
use sunrise_core::color::hsv_to_argb;

/// `graphics.text`: dropped when fully transparent.
fn text(out: &mut Vec<GuiDraw>, text: Text, x: i32, y: i32, color: u32, shadow: bool) {
    if color >> 24 != 0 {
        out.push(GuiDraw::Text {
            text,
            x,
            y,
            color,
            shadow,
        });
    }
}

/// `graphics.textWithBackdrop`; `background` is `Options.getBackgroundColor(0.0F)`.
pub fn text_with_backdrop(
    out: &mut Vec<GuiDraw>,
    t: Text,
    x: i32,
    y: i32,
    w: i32,
    color: u32,
    background: u32,
) {
    if background != 0 {
        // GuiGraphicsExtractor.textWithBackdrop adds two pixels around the
        // text's advance and the font's nine-pixel line height.
        out.push(fill(
            x - 2,
            y - 2,
            x + w + 2,
            y + 11,
            multiply(background, color),
        ));
    }
    text(out, t, x, y, color, true);
}

/// `Arrays.sort(T[], Comparator)` for the short arrays the HUD sorts. Its Javadoc
/// says it is adapted from Tim Peters's list sort for Python, and for fewer than 32
/// elements that sort is one run plus binary insertion, as Tim Peters describes it
/// in `listsort.txt` (CPython's `Objects/listsort.txt`): take the run at the start,
/// reversed in place when it is strictly descending, then insert each remaining
/// element by binary search after the elements equal to it, so the sort is stable.
/// The order of the comparisons matters because vanilla's comparator here is not a
/// total order. Longer arrays fall back to a stable sort.
pub fn java_sort<T>(a: &mut [T], cmp: impl Fn(&T, &T) -> Ordering) {
    let n = a.len();
    if n < 2 {
        return;
    }
    if n >= 32 {
        a.sort_by(cmp);
        return;
    }
    // The run at the start: strictly descending (then reversed) or non-descending.
    let mut run = 2;
    if cmp(&a[1], &a[0]) == Ordering::Less {
        while run < n && cmp(&a[run], &a[run - 1]) == Ordering::Less {
            run += 1;
        }
        a[..run].reverse();
    } else {
        while run < n && cmp(&a[run], &a[run - 1]) != Ordering::Less {
            run += 1;
        }
    }
    // Binary insertion of the rest, each element after the last one not greater.
    for start in run..n {
        let (mut left, mut right) = (0, start);
        while left < right {
            let mid = (left + right) / 2;
            if cmp(&a[start], &a[mid]) == Ordering::Less {
                right = mid;
            } else {
                left = mid + 1;
            }
        }
        a[left..=start].rotate_right(1);
    }
}

/// A `MobEffectInstance` as `extractEffects` sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectIcon {
    /// The effect id: vanilla's without namespace (`speed`), a mod's `<ns>:<path>`.
    pub id: String,
    /// `MobEffect.isBeneficial`.
    pub beneficial: bool,
    /// `IMobEffectExtension.getSortOrder`: `MobEffect.getColor` unless a content mod declared
    /// an order.
    pub sort_order: i32,
    pub ambient: bool,
    /// Remaining ticks, -1 for infinite.
    pub duration: i32,
    pub show_icon: bool,
}

impl From<&crate::effects::EffectInstance> for EffectIcon {
    fn from(effect: &crate::effects::EffectInstance) -> Self {
        let def = sunrise_game_data::potions::effect(effect.id);
        Self {
            id: effect.id.to_owned(),
            beneficial: def
                .is_some_and(|d| d.category == sunrise_game_data::potions::Category::Beneficial),
            sort_order: def.map_or(0, |d| d.sort_order),
            ambient: effect.ambient,
            duration: effect.duration,
            show_icon: effect.show_icon,
        }
    }
}

/// `MobEffectInstance.compareTo`, with NeoForge's sort order in the colour's place.
pub(crate) fn compare_effects(a: &EffectIcon, o: &EffectIcon) -> Ordering {
    if (a.duration <= 32147 || o.duration <= 32147) && !(a.ambient && o.ambient) {
        a.ambient
            .cmp(&o.ambient)
            .then((a.duration == -1).cmp(&(o.duration == -1)))
            .then(a.duration.cmp(&o.duration))
            .then(a.sort_order.cmp(&o.sort_order))
    } else {
        a.ambient
            .cmp(&o.ambient)
            .then(a.sort_order.cmp(&o.sort_order))
    }
}

/// `Hud.extractEffects`: `effects` in `getActiveEffects` order; `demo` moves
/// the icons below the demo timer.
pub fn effects(w: i32, demo: bool, effects: &[EffectIcon]) -> Vec<GuiDraw> {
    let mut out = Vec::new();
    let mut sorted: Vec<&EffectIcon> = effects.iter().collect();
    // Ordering.natural().reverse().sortedCopy.
    java_sort(&mut sorted, |a, b| compare_effects(b, a));
    let (mut beneficial, mut harmful) = (0, 0);
    for e in sorted.into_iter().filter(|e| e.show_icon) {
        let mut x = w;
        let mut y = 1 + if demo { 15 } else { 0 };
        if e.beneficial {
            beneficial += 1;
            x -= 25 * beneficial;
        } else {
            harmful += 1;
            x -= 25 * harmful;
            y += 26;
        }
        let mut alpha = 1.0f32;
        let background = if e.ambient {
            "hud/effect_background_ambient"
        } else {
            if e.duration != -1 && e.duration <= 200 {
                let remaining = e.duration;
                let used = 10 - remaining / 20;
                alpha = (remaining as f32 / 10.0 / 5.0 * 0.5).clamp(0.0, 0.5)
                    + sunrise_core::geometry::trig::cos(f64::from(
                        remaining as f32 * std::f32::consts::PI / 5.0,
                    )) * (used as f32 / 10.0 * 0.25).clamp(0.0, 0.25);
                alpha = alpha.clamp(0.0, 1.0);
            }
            "hud/effect_background"
        };
        out.push(GuiDraw::Sprite {
            sprite: Cow::Borrowed(background),
            x,
            y,
            w: 24,
            h: 24,
            region: None,
            color: crate::hud_layout::WHITE,
            blend: crate::hud_layout::Blend::Textured,
        });
        out.push(GuiDraw::Sprite {
            sprite: Cow::Owned(sunrise_game_data::potions::sprite(&e.id)),
            x: x + 3,
            y: y + 3,
            w: 18,
            h: 18,
            region: None,
            color: white(alpha),
            blend: crate::hud_layout::Blend::Textured,
        });
    }
    out
}

/// The saving indicator: `Hud.tickAutosaveIndicator` fades a value towards 1
/// while the server is saving and `extractSavingIndicator` draws the text.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SavingIndicator {
    last: f32,
    value: f32,
}
impl SavingIndicator {
    /// `Hud.tickAutosaveIndicator`: `Mth.lerp(0.2F, value, saving ? 1 : 0)`.
    pub fn tick(&mut self, saving: bool) {
        self.last = self.value;
        self.value += (if saving { 1.0 } else { 0.0 } - self.value) * 0.2;
    }
    /// `Hud.extractSavingIndicator` without the option check: the text in the
    /// bottom right corner.
    pub fn draw(
        &self,
        w: i32,
        h: i32,
        partial: f32,
        font: &Font,
        label: Text,
        background: u32,
    ) -> Vec<GuiDraw> {
        let mut out = Vec::new();
        if self.value <= 0.0 && self.last <= 0.0 {
            return out;
        }
        let fade = (self.last + (self.value - self.last) * partial).clamp(0.0, 1.0);
        let alpha = (255.0 * fade).floor() as u32;
        if alpha > 0 {
            let label_width = width(font, &label);
            let color = crate::hud_layout::argb(alpha, 255, 255, 255);
            text_with_backdrop(
                &mut out,
                label,
                w - label_width - 5,
                h - 9 - 5,
                label_width,
                color,
                background,
            );
        }
        out
    }
}

/// Titles and the action bar: `Hud.title`, `subtitle`, `titleTime`, the
/// fade times and `overlayMessageString` / `overlayMessageTime`.
#[derive(Clone, Debug, PartialEq)]
pub struct Titles {
    pub title: Option<Text>,
    pub subtitle: Option<Text>,
    pub time: i32,
    pub fade_in: i32,
    pub stay: i32,
    pub fade_out: i32,
    pub overlay: Option<Text>,
    pub overlay_time: i32,
    /// `animateOverlayMessageColor`: the "Now Playing" rainbow.
    pub overlay_animated: bool,
}
impl Default for Titles {
    fn default() -> Self {
        Self {
            title: None,
            subtitle: None,
            time: 0,
            fade_in: 10,
            stay: 70,
            fade_out: 20,
            overlay: None,
            overlay_time: 0,
            overlay_animated: false,
        }
    }
}
impl Titles {
    /// `setTitle`.
    pub fn set_title(&mut self, title: Text) {
        self.title = Some(title);
        self.time = self
            .fade_in
            .wrapping_add(self.stay)
            .wrapping_add(self.fade_out);
    }
    /// `setSubtitle`.
    pub fn set_subtitle(&mut self, subtitle: Text) {
        self.subtitle = Some(subtitle);
    }
    /// `setTimes`: negative values keep the current time.
    pub fn set_times(&mut self, fade_in: i32, stay: i32, fade_out: i32) {
        if fade_in >= 0 {
            self.fade_in = fade_in;
        }
        if stay >= 0 {
            self.stay = stay;
        }
        if fade_out >= 0 {
            self.fade_out = fade_out;
        }
        if self.time > 0 {
            self.time = self
                .fade_in
                .wrapping_add(self.stay)
                .wrapping_add(self.fade_out);
        }
    }
    /// `clearTitles`.
    pub fn clear(&mut self) {
        self.title = None;
        self.subtitle = None;
        self.time = 0;
    }
    /// `resetTitleTimes`.
    pub fn reset_times(&mut self) {
        (self.fade_in, self.stay, self.fade_out) = (10, 70, 20);
    }
    /// `setOverlayMessage`.
    pub fn set_overlay(&mut self, text: Text, animate: bool) {
        self.overlay = Some(text);
        self.overlay_time = 60;
        self.overlay_animated = animate;
    }
    /// The title and action bar part of `Hud.tick`.
    pub fn tick(&mut self) {
        if self.overlay_time > 0 {
            self.overlay_time -= 1;
        }
        if self.time > 0 {
            self.time -= 1;
            if self.time <= 0 {
                self.title = None;
                self.subtitle = None;
            }
        }
    }
    /// `Hud.extractOverlayMessage`: the action bar keeps its place however
    /// tall the health, food, air and mount rows above the hotbar are.
    pub fn overlay_message(
        &self,
        w: i32,
        h: i32,
        partial: f32,
        font: &Font,
        background: u32,
    ) -> Vec<GuiDraw> {
        let mut out = Vec::new();
        let Some(message) = &self.overlay else {
            return out;
        };
        if self.overlay_time <= 0 {
            return out;
        }
        let t = self.overlay_time as f32 - partial;
        let alpha = ((t * 255.0 / 20.0) as i32).min(255);
        if alpha > 0 {
            let message = message.resolve_legacy();
            // `Hud.extractOverlayMessage` translates to `guiHeight - 68`, a
            // constant the bars above the hotbar never move.
            out.push(GuiDraw::Push(vec![PoseOp::Translate(
                (w / 2) as f32,
                (h - 68) as f32,
            )]));
            let color = if self.overlay_animated {
                hsv_to_argb(t / 50.0, 0.7, 0.6, alpha as u32)
            } else {
                crate::hud_layout::argb(alpha as u32, 255, 255, 255)
            };
            let width = width(font, &message);
            text_with_backdrop(&mut out, message, -width / 2, -4, width, color, background);
            out.push(GuiDraw::Pop);
        }
        out
    }
    /// `Hud.extractTitle`.
    pub fn title(
        &self,
        w: i32,
        h: i32,
        partial: f32,
        font: &Font,
        background: u32,
    ) -> Vec<GuiDraw> {
        let mut out = Vec::new();
        let Some(title) = &self.title else {
            return out;
        };
        if self.time <= 0 {
            return out;
        }
        let t = self.time as f32 - partial;
        let mut alpha = 255;
        if self.time > self.fade_out.wrapping_add(self.stay) {
            let time = self
                .fade_in
                .wrapping_add(self.stay)
                .wrapping_add(self.fade_out) as f32
                - t;
            alpha = (time * 255.0 / self.fade_in as f32) as i32;
        }
        if self.time <= self.fade_out {
            alpha = (t * 255.0 / self.fade_out as f32) as i32;
        }
        let alpha = alpha.clamp(0, 255);
        if alpha > 0 {
            let title = title.resolve_legacy();
            out.push(GuiDraw::Push(vec![PoseOp::Translate(
                (w / 2) as f32,
                (h / 2) as f32,
            )]));
            out.push(GuiDraw::Push(vec![PoseOp::Scale(4.0, 4.0)]));
            let title_width = width(font, &title);
            let color = crate::hud_layout::argb(alpha as u32, 255, 255, 255);
            text_with_backdrop(
                &mut out,
                title,
                -title_width / 2,
                -10,
                title_width,
                color,
                background,
            );
            out.push(GuiDraw::Pop);
            if let Some(subtitle) = &self.subtitle {
                let subtitle = subtitle.resolve_legacy();
                out.push(GuiDraw::Push(vec![PoseOp::Scale(2.0, 2.0)]));
                let subtitle_width = width(font, &subtitle);
                text_with_backdrop(
                    &mut out,
                    subtitle,
                    -subtitle_width / 2,
                    5,
                    subtitle_width,
                    color,
                    background,
                );
                out.push(GuiDraw::Pop);
            }
            out.push(GuiDraw::Pop);
        }
        out
    }
}

/// The selected item as `Hud.tick` compares it: its item id and hover name.
#[derive(Clone, Debug, PartialEq)]
pub struct HeldName {
    pub item: String,
    /// `ItemStack.getHoverName`.
    pub hover_name: Text,
    /// `getRarity().color()`.
    pub rarity_color: u32,
    /// The stack has `CUSTOM_NAME`.
    pub custom_name: bool,
}
impl HeldName {
    /// The name as `Hud.extractSelectedItemName` draws it: the hover name in
    /// its rarity colour, italic when the stack has a custom name.
    pub fn styled(&self) -> Text {
        let name = self.hover_name.clone().with_color(self.rarity_color);
        if !self.custom_name {
            return name;
        }
        name.with_style(&Style {
            italic: Some(true),
            ..Style::default()
        })
    }
}

/// `Hud.toolHighlightTimer` and `lastToolHighlight`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolHighlight {
    pub timer: i32,
    pub last: Option<HeldName>,
    /// A part's `highlight_tip` for `last`, asked each tick the name shows:
    /// drawn in place of `last`'s styled name. It never restarts the timer.
    pub tip: Option<Text>,
}
impl ToolHighlight {
    /// The selected-item part of `Hud.tick`; `display_time` is the
    /// `notificationDisplayTime` option.
    pub fn tick(&mut self, selected: Option<HeldName>, display_time: f64) {
        match &selected {
            None => self.timer = 0,
            Some(s) => {
                let changed = self
                    .last
                    .as_ref()
                    .is_none_or(|l| l.item != s.item || l.hover_name != s.hover_name);
                if changed {
                    self.timer = (40.0 * display_time) as i32;
                } else if self.timer > 0 {
                    self.timer -= 1;
                }
            }
        }
        self.last = selected;
    }
    /// `Hud.extractSelectedItemName`; `can_hurt` is
    /// `gameMode.canHurtPlayer()` (survival and adventure). The name sits 59
    /// pixels above the bottom edge whatever the bars above the hotbar do,
    /// and 14 lower when the mode cannot hurt the player.
    pub fn draw(
        &self,
        w: i32,
        h: i32,
        can_hurt: bool,
        font: &Font,
        background: u32,
    ) -> Vec<GuiDraw> {
        let mut out = Vec::new();
        let Some(last) = &self.last else {
            return out;
        };
        if self.timer <= 0 {
            return out;
        }
        let name = self.tip.clone().unwrap_or_else(|| last.styled());
        let str_width = width(font, &name);
        let x = (w - str_width) / 2;
        let mut y = h - 59;
        if !can_hurt {
            y += 14;
        }
        let alpha = ((self.timer as f32 * 256.0 / 10.0) as i32).min(255);
        if alpha > 0 {
            let color = crate::hud_layout::argb(alpha as u32, 255, 255, 255);
            text_with_backdrop(&mut out, name, x, y, str_width, color, background);
        }
        out
    }
}

/// One `LerpingBossEvent` as `BossHealthOverlay` draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct BossBar {
    pub name: Text,
    /// `getProgress()` (the lerped value).
    pub progress: f32,
    /// `BossBarColor` ordinal: pink, blue, red, green, yellow, purple, white.
    pub color: usize,
    /// `BossBarOverlay` ordinal: progress, notched_6, _10, _12, _20.
    pub overlay: usize,
}
const BOSS_COLORS: [&str; 7] = ["pink", "blue", "red", "green", "yellow", "purple", "white"];
const BOSS_OVERLAYS: [&str; 5] = [
    "progress",
    "notched_6",
    "notched_10",
    "notched_12",
    "notched_20",
];

/// Where one boss bar is drawn: its top-left corner and the spacing to the
/// next bar's `y`, as `boss_overlay` asks its `place` callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BossBarPlace {
    pub x: i32,
    pub y: i32,
    pub increment: i32,
}

/// `BossHealthOverlay.extractRenderState`: the bars in event order, 19 pixels
/// apart from y = 12 until a third of the screen height. `place` is asked for
/// each bar (its index in `bars`) and may move it or change the spacing to the
/// next; it returns false to skip drawing it, the spacing still applied.
pub fn boss_overlay(
    w: i32,
    h: i32,
    bars: &[BossBar],
    font: &Font,
    mut place: impl FnMut(usize, &mut BossBarPlace) -> bool,
) -> Vec<GuiDraw> {
    let mut out = Vec::new();
    let mut y_offset = 12;
    for (index, bar) in bars.iter().enumerate() {
        let mut at = BossBarPlace {
            x: w / 2 - 91,
            y: y_offset,
            increment: 10 + 9,
        };
        if place(index, &mut at) {
            let (x_left, y) = (at.x, at.y);
            let part = |out: &mut Vec<GuiDraw>, width: i32, kind: &str| {
                let sprite = |name: String| GuiDraw::Sprite {
                    sprite: Cow::Owned(format!("boss_bar/{name}_{kind}")),
                    x: x_left,
                    y,
                    w: width,
                    h: 5,
                    region: Some([182, 5, 0, 0]),
                    color: crate::hud_layout::WHITE,
                    blend: crate::hud_layout::Blend::Textured,
                };
                out.push(sprite(BOSS_COLORS[bar.color].to_owned()));
                if bar.overlay != 0 {
                    out.push(sprite(BOSS_OVERLAYS[bar.overlay].to_owned()));
                }
            };
            part(&mut out, 182, "background");
            let progress = crate::hud_layout::lerp_discrete(bar.progress, 0, 182);
            if progress > 0 {
                part(&mut out, progress, "progress");
            }
            let name = bar.name.resolve_legacy();
            let width = width(font, &name);
            // The title stays centred over the bar wherever it is moved. A mod may
            // have written any i32, so saturate rather than overflow.
            text(
                &mut out,
                name,
                x_left.saturating_add(91).saturating_sub(width / 2),
                y.saturating_sub(9),
                crate::hud_layout::WHITE,
                true,
            );
        }
        y_offset = y_offset.saturating_add(at.increment);
        if y_offset >= h / 3 {
            break;
        }
    }
    out
}

/// `BossHealthOverlay`'s first bar's top edge, in GUI px (its name sits 9 px above).
pub const BOSS_BAR_TOP: i32 = 12;
/// `BossHealthOverlay`'s step from one bar to the next, in GUI px (`10 + 9`).
pub const BOSS_BAR_STEP: i32 = 10 + 9;
/// A boss bar's sprite height, in GUI px.
pub const BOSS_BAR_HEIGHT: i32 = 5;
/// A boss bar's sprite width, in GUI px; it is centred on the view.
pub const BOSS_BAR_WIDTH: i32 = 182;
/// Half the hotbar's width, in GUI px (`Hud`'s `screenWidth / 2 - 91`): the status rows above it
/// span the same.
pub const HOTBAR_HALF_WIDTH: i32 = 91;

/// How many of `n` boss bars `BossHealthOverlay.extractRenderState` draws on a view `h` GUI px
/// tall: it stops once the next bar's top reaches a third of the height (integer division,
/// as vanilla's `guiHeight() / 3`), but always draws the first.
pub fn boss_bars_drawn(h: i32, n: usize) -> usize {
    let mut drawn = 0;
    let mut y = BOSS_BAR_TOP;
    while drawn < n {
        drawn += 1;
        y += BOSS_BAR_STEP;
        if y >= h / 3 {
            break;
        }
    }
    drawn
}

/// The bottom edge, in GUI px from the view's top, of the last of `n` boss bars a view `h` GUI
/// px tall shows (`boss_overlay`'s layout); 0 when there are none. Names sit above their bar,
/// so nothing of the overlay reaches below this.
pub fn boss_bars_bottom(h: i32, n: usize) -> i32 {
    match boss_bars_drawn(h, n) {
        0 => 0,
        k => BOSS_BAR_TOP + BOSS_BAR_STEP * (k as i32 - 1) + BOSS_BAR_HEIGHT,
    }
}

/// `JumpableVehicleBar.extractBackground`: `cooldown` is the mount's jump
/// cooldown and `scale` the player's `getJumpRidingScale()`.
pub fn jump_bar(w: i32, h: i32, cooldown: i32, scale: f32) -> Vec<GuiDraw> {
    let (left, top) = ((w - 182) / 2, h - 24 - 5);
    let sprite = |name: &'static str, width: i32, region: Option<[i32; 4]>| GuiDraw::Sprite {
        sprite: Cow::Borrowed(name),
        x: left,
        y: top,
        w: width,
        h: 5,
        region,
        color: crate::hud_layout::WHITE,
        blend: crate::hud_layout::Blend::Textured,
    };
    let mut out = vec![sprite("hud/jump_bar_background", 182, None)];
    if cooldown > 0 {
        out.push(sprite("hud/jump_bar_cooldown", 182, None));
    } else {
        let progress = crate::hud_layout::lerp_discrete(scale, 0, 182);
        if progress > 0 {
            out.push(sprite(
                "hud/jump_bar_progress",
                progress,
                Some([182, 5, 0, 0]),
            ));
        }
    }
    out
}

/// `String.CASE_INSENSITIVE_ORDER` over UTF-16 code units.
pub fn compare_ignore_case(a: &str, b: &str) -> Ordering {
    fn single(mut it: impl Iterator<Item = char>, c: char) -> char {
        match (it.next(), it.next()) {
            (Some(m), None) => m,
            _ => c,
        }
    }
    let unit = |u: u16| char::from_u32(u32::from(u));
    let (x, y): (Vec<u16>, Vec<u16>) = (a.encode_utf16().collect(), b.encode_utf16().collect());
    for (&p, &q) in x.iter().zip(&y) {
        if p == q {
            continue;
        }
        let (Some(c1), Some(c2)) = (unit(p), unit(q)) else {
            return p.cmp(&q);
        };
        let (u1, u2) = (single(c1.to_uppercase(), c1), single(c2.to_uppercase(), c2));
        if u1 != u2 {
            let (l1, l2) = (single(u1.to_lowercase(), u1), single(u2.to_lowercase(), u2));
            if l1 != l2 {
                return (l1 as u32).cmp(&(l2 as u32));
            }
        }
    }
    x.len().cmp(&y.len())
}

/// `Hud.displayScoreboardSidebar` for `objective`; `background` and
/// `header` are `Options.getBackgroundColor(0.3F)` and `(0.4F)`.
pub fn sidebar(
    w: i32,
    h: i32,
    board: &crate::scoreboard::Scoreboard,
    objective: &crate::scoreboard::Objective,
    font: &Font,
    background: u32,
    header: u32,
) -> Vec<GuiDraw> {
    use crate::scoreboard::NumberFormat;
    let format = objective.format_or_default(NumberFormat::sidebar_default());
    let mut entries: Vec<_> = board
        .list_scores(&objective.name)
        .into_iter()
        .filter(|e| !e.is_hidden())
        .collect();
    // SCORE_DISPLAY_ORDER: highest value first, then owners case-insensitively.
    java_sort(&mut entries, |a, b| {
        b.value
            .cmp(&a.value)
            .then_with(|| compare_ignore_case(&a.owner, &b.owner))
    });
    entries.truncate(15);
    // Font draws each literal through StringDecomposer.iterateFormatted:
    // legacy `§` codes style what follows and are not drawn.
    let rows: Vec<(Text, Text, i32)> = entries
        .iter()
        .map(|e| {
            let name = match board.players_team(&e.owner) {
                Some(team) => team.formatted_name(e.owner_name()),
                None => e.owner_name(),
            }
            .resolve_legacy();
            let score = e.format_value(&format).resolve_legacy();
            let score_width = width(font, &score);
            (name, score, score_width)
        })
        .collect();
    let title = objective.display_text().resolve_legacy();
    let title_width = width(font, &title);
    let spacer = font.width(": ") as i32;
    let mut biggest = title_width;
    for (name, _, score_width) in &rows {
        let extra = if *score_width > 0 {
            spacer + score_width
        } else {
            0
        };
        biggest = biggest.max(width(font, name) + extra);
    }
    let count = rows.len() as i32;
    let height = count * 9;
    let bottom = h / 2 + height / 3;
    let left = w - biggest - 3;
    let right = w - 3 + 2;
    let header_y = bottom - count * 9;
    let mut out = vec![
        fill(left - 2, header_y - 9 - 1, right, header_y - 1, header),
        fill(left - 2, header_y - 1, right, bottom, background),
    ];
    let white = crate::hud_layout::WHITE;
    text(
        &mut out,
        title,
        left + biggest / 2 - title_width / 2,
        header_y - 9,
        white,
        false,
    );
    for (i, (name, score, score_width)) in rows.into_iter().enumerate() {
        let y = bottom - (count - i as i32) * 9;
        text(&mut out, name, left, y, white, false);
        text(&mut out, score, right - score_width, y, white, false);
    }
    out
}

/// What `GuiGraphicsExtractor.itemDecorations` draws over a stack.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemDecorations<'a> {
    pub count: u32,
    /// The text shown instead of the count, if any.
    pub count_text: Option<&'a str>,
    /// `isBarVisible`: `getBarWidth` and `getBarColor` (RGB).
    pub bar: Option<(i32, u32)>,
    /// `ItemCooldowns.getCooldownPercent` of the stack.
    pub cooldown: f32,
}

/// `Item.getBarWidth` and `getBarColor` for a damaged stack (`isDamaged`).
pub fn damage_bar(damage: i32, max_damage: i32) -> Option<(i32, u32)> {
    sunrise_items::properties::damage_bar(damage, max_damage).map(|bar| (bar.width, bar.color))
}

/// Format a stack size, optionally with the yellow quick-craft prefix, in caller-owned storage.
/// The buffer holds ten decimal digits and the UTF-8 `§e` prefix.
pub fn item_count_text(mut count: u32, capped: bool, buf: &mut [u8; 13]) -> &str {
    let mut at = buf.len();
    loop {
        at -= 1;
        buf[at] = b'0' + (count % 10) as u8;
        count /= 10;
        if count == 0 {
            break;
        }
    }
    if capped {
        at -= "§e".len();
        buf[at..at + "§e".len()].copy_from_slice("§e".as_bytes());
    }
    std::str::from_utf8(&buf[at..]).unwrap()
}

enum ItemDecoration<'a> {
    Rect([i32; 4], u32),
    Count(&'a str, i32, i32),
}

impl ItemDecorations<'_> {
    /// GuiGraphicsExtractor.itemDecorations, in extraction order. The count's backing
    /// bytes are lent just for the callback, including the default decimal stack size.
    fn visit(&self, x: i32, y: i32, font: &Font, mut draw: impl FnMut(ItemDecoration<'_>)) {
        if let Some((width, color)) = self.bar {
            // GuiGraphicsExtractor.itemBar forms its endpoints with Java int arithmetic.
            let (left, top) = (x.wrapping_add(2), y.wrapping_add(13));
            draw(ItemDecoration::Rect(
                [left, top, left.wrapping_add(13), top.wrapping_add(2)],
                0xFF00_0000,
            ));
            draw(ItemDecoration::Rect(
                [left, top, left.wrapping_add(width), top.wrapping_add(1)],
                color | 0xFF00_0000,
            ));
        }
        if self.cooldown > 0.0 {
            let top = y.wrapping_add(crate::hud_layout::floor(16.0 * (1.0 - self.cooldown)));
            let bottom = top.wrapping_add(crate::hud_layout::ceil(16.0 * self.cooldown));
            draw(ItemDecoration::Rect(
                [x, top, x.wrapping_add(16), bottom],
                0x7FFF_FFFF,
            ));
        }
        if self.count != 1 || self.count_text.is_some() {
            let mut buf = [0; 13];
            let amount = match self.count_text {
                Some(text) => text,
                None => item_count_text(self.count, false, &mut buf),
            };
            let width = font.width(amount) as i32;
            draw(ItemDecoration::Count(
                amount,
                x.wrapping_add(17).wrapping_sub(width),
                y.wrapping_add(9),
            ));
        }
    }
}

/// Paint the standard slot decorations at a GUI origin without collecting a replay list.
pub fn paint_item_decorations(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    [x, y]: [f32; 2],
    decorations: &ItemDecorations<'_>,
) {
    let start = batch.vertices.len();
    decorations.visit(0, 0, &atlas.font, |draw| match draw {
        ItemDecoration::Rect(rect, color) => {
            crate::hud_layout::paint_fill_endpoints(batch, atlas, rect, color);
        }
        ItemDecoration::Count(amount, x, y) => {
            batch.text(atlas, amount, x as f32, y as f32, u32::MAX, true);
        }
    });
    if [x, y] != [0.0; 2] {
        for vertex in &mut batch.vertices[start..] {
            vertex.pos[0] += x;
            vertex.pos[1] += y;
        }
    }
}

/// Record the same primitives for the HUD parity probe.
pub fn item_decorations(x: i32, y: i32, d: &ItemDecorations<'_>, font: &Font) -> Vec<GuiDraw> {
    let mut out = vec![GuiDraw::Push(Vec::new())];
    d.visit(x, y, font, |draw| match draw {
        ItemDecoration::Rect([x0, y0, x1, y1], color) => out.push(fill(x0, y0, x1, y1, color)),
        ItemDecoration::Count(amount, x, y) => text(
            &mut out,
            Text::literal(amount),
            x,
            y,
            crate::hud_layout::WHITE,
            true,
        ),
    });
    out.push(GuiDraw::Pop);
    out
}

/// A full-screen `graphics.blit` of `textures/<texture>.png`.
fn screen_blit(
    w: i32,
    h: i32,
    texture: impl Into<Cow<'static, str>>,
    blend: Blend,
    color: u32,
) -> GuiDraw {
    GuiDraw::Blit {
        texture: texture.into(),
        blend,
        x: 0,
        y: 0,
        w,
        h,
        uv: [0.0, 0.0],
        src: [w, h],
        tex: [w, h],
        color,
    }
}

/// `Hud.extractVignette`: `brightness` is `vignetteBrightness` and
/// `border_warning` the world border warning strength (0 when far).
pub fn vignette(w: i32, h: i32, brightness: f32, border_warning: f32) -> GuiDraw {
    let brightness = brightness.clamp(0.0, 1.0);
    let color = if border_warning > 0.0 {
        let warning = border_warning.clamp(0.0, 1.0);
        let red = brightness * (1.0 - warning);
        let green_blue = brightness + (1.0 - brightness) * warning;
        color_from_float(1.0, red, green_blue, green_blue)
    } else {
        color_from_float(1.0, brightness, brightness, brightness)
    };
    screen_blit(w, h, "misc/vignette", Blend::Vignette, color)
}

pub use sunrise_border::worldborder::border_warning;

/// `Hud.extractSpyglassOverlay`.
pub fn spyglass(w: i32, h: i32, scale: f32) -> Vec<GuiDraw> {
    let src = w.min(h) as f32;
    let ratio = (w as f32 / src).min(h as f32 / src) * scale;
    let width = crate::hud_layout::floor(src * ratio);
    let height = crate::hud_layout::floor(src * ratio);
    let left = (w - width) / 2;
    let top = (h - height) / 2;
    let (right, bottom) = (left + width, top + height);
    vec![
        GuiDraw::Blit {
            texture: Cow::Borrowed("misc/spyglass_scope"),
            blend: Blend::Textured,
            x: left,
            y: top,
            w: width,
            h: height,
            uv: [0.0, 0.0],
            src: [width, height],
            tex: [width, height],
            color: crate::hud_layout::WHITE,
        },
        fill(0, bottom, w, h, 0xFF00_0000),
        fill(0, 0, w, top, 0xFF00_0000),
        fill(0, top, left, bottom, 0xFF00_0000),
        fill(right, top, w, bottom, 0xFF00_0000),
    ]
}

/// `Hud.extractPortalOverlay`: the nether portal block sprite over the screen.
pub fn portal_overlay(w: i32, h: i32, mut alpha: f32) -> GuiDraw {
    if alpha < 1.0 {
        alpha *= alpha;
        alpha *= alpha;
        alpha = alpha * 0.8 + 0.2;
    }
    GuiDraw::AtlasSprite {
        sprite: Cow::Borrowed("block/nether_portal"),
        x: 0,
        y: 0,
        w,
        h,
        color: white(alpha),
    }
}

/// `Hud.extractConfusionOverlay`: the nausea swirl scaled about the centre.
pub fn confusion_overlay(w: i32, h: i32, strength: f32) -> Vec<GuiDraw> {
    let size = 2.0 + strength * (1.0 - 2.0);
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    vec![
        GuiDraw::Push(vec![
            PoseOp::Translate(cx, cy),
            PoseOp::Scale(size, size),
            PoseOp::Translate(-cx, -cy),
        ]),
        screen_blit(
            w,
            h,
            "misc/nausea",
            Blend::Nausea,
            color_from_float(1.0, 0.2 * strength, 0.4 * strength, 0.2 * strength),
        ),
        GuiDraw::Pop,
    ]
}

/// What `Hud.extractCameraOverlays` reads.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CameraOverlays {
    /// `Options.vignette`: `vignetteBrightness` and the border warning strength.
    pub vignette: Option<(f32, f32)>,
    pub first_person: bool,
    /// `LocalPlayer.isScoping`.
    pub scoping: bool,
    /// `DeltaTracker.getGameTimeDeltaTicks`.
    pub game_time_delta: f32,
    /// `Equippable.cameraOverlay` textures (`misc/pumpkinblur`) of the worn
    /// items in `EquipmentSlot` order.
    pub equipment: Vec<String>,
    /// `getTicksFrozen` and `getPercentFrozen`.
    pub ticks_frozen: i32,
    pub percent_frozen: f32,
    /// The partial tick and `oPortalEffectIntensity` / `portalEffectIntensity`.
    pub partial: f32,
    pub portal: [f32; 2],
    /// `getEffectBlendFactor(NAUSEA, partial)` and `Options.screenEffectScale`.
    pub nausea: f32,
    pub screen_effect_scale: f32,
}

/// `Hud.extractCameraOverlays`, easing `scope_scale` (`Hud.scopeScale`).
pub fn camera_overlays(w: i32, h: i32, i: &CameraOverlays, scope_scale: &mut f32) -> Vec<GuiDraw> {
    let mut out = Vec::new();
    if let Some((brightness, warning)) = i.vignette {
        out.push(vignette(w, h, brightness, warning));
    }
    *scope_scale += 0.5 * i.game_time_delta * (1.125 - *scope_scale);
    if i.first_person {
        if i.scoping {
            out.extend(spyglass(w, h, *scope_scale));
        } else {
            *scope_scale = 0.5;
            for texture in &i.equipment {
                out.push(screen_blit(
                    w,
                    h,
                    texture.clone(),
                    Blend::Textured,
                    crate::hud_layout::WHITE,
                ));
            }
        }
    }
    if i.ticks_frozen > 0 {
        out.push(screen_blit(
            w,
            h,
            "misc/powder_snow_outline",
            Blend::Textured,
            white(i.percent_frozen),
        ));
    }
    let portal = i.portal[0] + i.partial * (i.portal[1] - i.portal[0]);
    if portal > 0.0 {
        out.push(portal_overlay(w, h, portal));
    } else if i.nausea > 0.0 && i.screen_effect_scale < 1.0 {
        out.extend(confusion_overlay(
            w,
            h,
            i.nausea * (1.0 - i.screen_effect_scale),
        ));
    }
    out
}

/// `Hud.extractSleepOverlay`.
pub fn sleep_overlay(w: i32, h: i32, sleep_timer: i32) -> Vec<GuiDraw> {
    if sleep_timer <= 0 {
        return Vec::new();
    }
    let timer = sleep_timer as f32;
    let mut amount = timer / 100.0;
    if amount > 1.0 {
        amount = 1.0 - (timer - 100.0) / 10.0;
    }
    let color = (((220.0 * amount) as i32) << 24) as u32 | 0x10_1020;
    vec![fill(0, 0, w, h, color)]
}

// ---- subtitles (`SubtitleOverlay`) ------------------------------------------
//
// Closed captions for the sounds the player could hear, with direction arrows
// and a fade over the notification display time. Like vanilla, the overlay
// listens to the sound engine only from the frame that renders it with the
// "Show Subtitles" option on until a frame renders with it off; turning it
// off keeps the captions it has (they show again if the option comes back
// before they expire).

/// `SubtitleOverlay.DISPLAY_TIME` (milliseconds).
const DISPLAY_TIME: i64 = 3000;
/// `LOOPING_DISPLAY_FULL_BRIGHTNESS_TIME`: looping sounds stay at full brightness this long.
const LOOPING_FULL_BRIGHTNESS: i64 = 500;

#[derive(Clone, Copy, Debug, PartialEq)]
struct PlayedAt {
    location: [f64; 3],
    time: i64,
}
#[derive(Clone, Debug)]
struct Subtitle {
    /// The translation key of the sound event's subtitle (`Component.translatable`).
    key: String,
    range: f32,
    played: Vec<PlayedAt>,
    looping: bool,
}
fn distance_sqr(a: [f64; 3], b: [f64; 3]) -> f64 {
    let (dx, dy, dz) = (a[0] - b[0], a[1] - b[1], a[2] - b[2]);
    dx * dx + dy * dy + dz * dz
}
/// `Vec3.closerThan(pos, distance)`.
fn closer_than(a: [f64; 3], b: [f64; 3], range: f32) -> bool {
    let r = f64::from(range);
    distance_sqr(a, b) < r * r
}
/// `Vec3.equals`: `Double.compare` on each axis.
fn same_location(a: [f64; 3], b: [f64; 3]) -> bool {
    let bits = |v: f64| {
        if v.is_nan() {
            f64::NAN.to_bits()
        } else {
            v.to_bits()
        }
    };
    (0..3).all(|i| bits(a[i]) == bits(b[i]))
}
impl Subtitle {
    /// `getBestSubtitleCandidate`: the only play, else the latest in range
    /// (the farthest of equally recent ones; the first among full ties).
    fn best_candidate(&self, position: [f64; 3]) -> Option<PlayedAt> {
        match self.played.as_slice() {
            [] => None,
            [only] => Some(*only),
            many => many
                .iter()
                .filter(|p| closer_than(p.location, position, self.range))
                .fold(None, |best: Option<PlayedAt>, p| match best {
                    Some(b)
                        if b.time > p.time
                            || b.time == p.time
                                && distance_sqr(b.location, position).sqrt()
                                    >= distance_sqr(p.location, position).sqrt() =>
                    {
                        Some(b)
                    }
                    _ => Some(*p),
                }),
        }
    }
    fn refresh(&mut self, location: [f64; 3], now: i64) {
        self.played.retain(|p| !same_location(location, p.location));
        self.played.push(PlayedAt {
            location,
            time: now,
        });
    }
    fn audible_from(&self, camera: [f64; 3]) -> bool {
        if self.range.is_infinite() {
            return true;
        }
        self.best_candidate(camera)
            .is_some_and(|p| closer_than(camera, p.location, self.range))
    }
    fn purge_old_instances(&mut self, max_age: f64, now: i64) {
        self.played.retain(|p| ((now - p.time) as f64) <= max_age);
    }
    /// `getBrightness`: fades from 255 to 75 over the display time.
    fn brightness(&self, at: PlayedAt, multiplier: f64, now: i64) -> i32 {
        let full = if self.looping {
            LOOPING_FULL_BRIGHTNESS
        } else {
            0
        };
        let age = (now - at.time - full).max(0) as f32;
        let t = age / (((DISPLAY_TIME - full) as f64) * multiplier) as f32;
        let v = if t < 0.0 {
            255.0
        } else if t > 1.0 {
            75.0
        } else {
            255.0 + t * (75.0 - 255.0_f32)
        };
        v.floor() as i32
    }
}

/// What a frame needs to render the overlay: the sound listener, the
/// accessibility options and the GUI size.
#[derive(Clone, Copy, Debug)]
pub struct SubtitleFrame {
    /// `options.showSubtitles`.
    pub show: bool,
    /// `SoundManager.getListenerTransform`: position, forward and up.
    pub position: [f64; 3],
    pub forward: [f64; 3],
    pub up: [f64; 3],
    /// `options.notificationDisplayTime`.
    pub multiplier: f64,
    /// `options.getBackgroundColor(0.8F)` (ARGB, `Settings::text_background`).
    pub background: u32,
    pub width: i32,
    pub height: i32,
}
/// Milliseconds on a monotonic clock (`Util.getMillis`).
pub fn now_ms() -> i64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as i64
}
#[derive(Default)]
pub struct SubtitleOverlay {
    subtitles: Vec<Subtitle>,
    listening: bool,
}
impl SubtitleOverlay {
    /// Whether the overlay is one of the sound engine's listeners.
    pub fn listening(&self) -> bool {
        self.listening
    }
    /// `onPlaySound` for a sound the engine played while the overlay listens:
    /// a subtitle already listed (by its text) refreshes its location.
    pub fn on_play(
        &mut self,
        subtitle: Option<&str>,
        location: [f64; 3],
        range: f32,
        looping: bool,
        now: i64,
    ) {
        let Some(key) = subtitle else {
            return;
        };
        if let Some(s) = self.subtitles.iter_mut().find(|s| s.key == key) {
            s.refresh(location, now);
            return;
        }
        self.subtitles.push(Subtitle {
            key: key.to_owned(),
            range,
            played: vec![PlayedAt {
                location,
                time: now,
            }],
            looping,
        });
    }
    /// `extractRenderState`: starts or stops listening as the option says,
    /// forgets old plays and lays out the boxes at the bottom right.
    pub fn extract(&mut self, frame: &SubtitleFrame, font: &Font, now: i64) -> Vec<GuiDraw> {
        let mut out = Vec::new();
        if self.listening != frame.show {
            self.listening = frame.show;
        }
        if !self.listening {
            return out;
        }
        let position = frame.position;
        let (f, u) = (frame.forward, frame.up);
        // ListenerTransform.right: forward x up.
        let right = [
            f[1] * u[2] - f[2] * u[1],
            f[2] * u[0] - f[0] * u[2],
            f[0] * u[1] - f[1] * u[0],
        ];
        let width_of = |t: &Text| width(font, t);
        let mut audible = Vec::new();
        let mut width = 0;
        for (i, s) in self.subtitles.iter_mut().enumerate() {
            if !s.played.is_empty() {
                s.purge_old_instances(3000.0 * frame.multiplier, now);
            }
            if s.audible_from(position) && !s.played.is_empty() {
                let text_width = width_of(&Text::translate(&s.key, &[]));
                width = width.max(text_width);
                audible.push((i, text_width));
            }
        }
        if audible.is_empty() {
            return out;
        }
        let w = |s: &str| font.width(s) as i32;
        width += w("<") + w(" ") + w(">") + w(" ");
        let mut row = 0;
        for (i, text_width) in audible {
            let s = &self.subtitles[i];
            let text_value = Text::translate(&s.key, &[]);
            let Some(closest) = s.best_candidate(position) else {
                continue;
            };
            let mut delta = [
                closest.location[0] - position[0],
                closest.location[1] - position[1],
                closest.location[2] - position[2],
            ];
            // Vec3.normalize.
            let length = distance_sqr(delta, [0.0; 3]).sqrt();
            delta = if length < f64::from(1.0e-5_f32) {
                [0.0; 3]
            } else {
                delta.map(|v| v / length)
            };
            let dot = |a: [f64; 3]| a[0] * delta[0] + a[1] * delta[1] + a[2] * delta[2];
            let (rightness, forwardness) = (dot(right), dot(f));
            let in_view = forwardness > 0.5;
            let half_width = width / 2;
            let height = 9;
            let half_height = height / 2;
            let brightness = s.brightness(closest, frame.multiplier, now);
            out.push(GuiDraw::Push(vec![
                PoseOp::Translate(
                    frame.width as f32 - half_width as f32 * 1.0 - 2.0,
                    (frame.height - 35) as f32 - (row * (height + 1)) as f32 * 1.0,
                ),
                PoseOp::Scale(1.0, 1.0),
            ]));
            out.push(fill(
                -half_width - 1,
                -half_height - 1,
                half_width + 1,
                half_height + 1,
                frame.background,
            ));
            let b = brightness as u32 & 0xFF;
            let color = 0xFF00_0000 | b << 16 | b << 8 | b;
            if !in_view {
                if rightness > 0.0 {
                    text(
                        &mut out,
                        Text::literal(">"),
                        half_width - w(">"),
                        -half_height,
                        color,
                        true,
                    );
                } else if rightness < 0.0 {
                    text(
                        &mut out,
                        Text::literal("<"),
                        -half_width,
                        -half_height,
                        color,
                        true,
                    );
                }
            }
            text(
                &mut out,
                text_value,
                -text_width / 2,
                -half_height,
                color,
                true,
            );
            out.push(GuiDraw::Pop);
            row += 1;
        }
        out
    }
}

#[cfg(test)]
mod boss_overlay_tests {
    use super::*;
    use crate::hud::Rect;
    use std::collections::HashMap;

    fn font() -> Font {
        // The missing-glyph metrics let these tests run without game assets.
        Font::load(
            &sunrise_assets::resource_source::ResourceSource::default(),
            &HashMap::new(),
            &[],
            (1, 1),
            (0, 0),
            Rect {
                u0: 0.0,
                v0: 0.0,
                u1: 1.0,
                v1: 1.0,
                w: 1,
                h: 1,
            },
        )
    }

    fn bars(n: usize) -> Vec<BossBar> {
        (0..n)
            .map(|_| BossBar {
                name: Text::literal("Boss"),
                progress: 1.0,
                color: 0,
                overlay: 0,
            })
            .collect()
    }

    /// The top-left corner of each bar's background sprite, in draw order.
    fn backgrounds(draws: &[GuiDraw]) -> Vec<(i32, i32)> {
        draws
            .iter()
            .filter_map(|d| match d {
                GuiDraw::Sprite { sprite, x, y, .. } if sprite.ends_with("_background") => {
                    Some((*x, *y))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn bars_stack_19_apart_from_12_and_cancelled_bars_keep_their_spacing() {
        let font = font();
        let none = boss_overlay(400, 300, &bars(3), &font, |_, _| true);
        assert_eq!(backgrounds(&none), [(109, 12), (109, 31), (109, 50)]);
        // Moving one bar's y doesn't move the next; cancelling one keeps its spacing.
        let moved = boss_overlay(400, 300, &bars(3), &font, |i, at| {
            if i == 0 {
                at.y = 100;
            }
            i != 1
        });
        assert_eq!(backgrounds(&moved), [(109, 100), (109, 50)]);
    }

    /// Values a mod may legally write at the extremes of `i32` lay out without overflow
    /// (Developer builds check overflow and would panic).
    #[test]
    fn extreme_positions_and_spacing_saturate() {
        let font = font();
        let draws = boss_overlay(400, 300, &bars(2), &font, |i, at| {
            if i == 0 {
                at.x = i32::MAX;
                at.y = i32::MIN;
            }
            true
        });
        assert_eq!(backgrounds(&draws), [(i32::MAX, i32::MIN), (109, 31)]);
        let draws = boss_overlay(400, 300, &bars(2), &font, |_, at| {
            at.increment = i32::MAX;
            false
        });
        assert!(draws.is_empty());
        let draws = boss_overlay(400, 300, &bars(3), &font, |i, at| {
            at.increment = if i == 0 { i32::MIN } else { 19 };
            true
        });
        assert_eq!(backgrounds(&draws).len(), 3);
    }

    fn crop_atlas() -> crate::hud::HudAtlas {
        let unit = |w, h| Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            w,
            h,
        };
        let mut atlas = crate::hud::HudAtlas::build(
            &sunrise_assets::resource_source::ResourceSource::directory(
                "/nonexistent/sunrise-test-assets".into(),
            ),
        )
        .unwrap();
        for (name, rect) in [
            ("hud/crosshair", unit(15, 15)),
            ("hud/crosshair_attack_indicator_background", unit(16, 4)),
            ("hud/crosshair_attack_indicator_progress", unit(16, 4)),
            ("boss_bar/pink_background", unit(182, 5)),
            ("boss_bar/pink_progress", unit(182, 5)),
        ] {
            let sprite = crate::hud::GuiSprite::Present {
                rect,
                scaling: None,
            };
            atlas.gui.insert(name.into(), sprite);
        }
        atlas
    }

    fn sprites_only(draws: Vec<GuiDraw>) -> Vec<GuiDraw> {
        let is_sprite = |d: &GuiDraw| matches!(d, GuiDraw::Sprite { .. });
        draws.into_iter().filter(is_sprite).collect()
    }

    #[test]
    fn a_cropped_crosshair_keeps_its_invert_and_boss_bars_crop_with_alpha_through_one_path() {
        use crate::hud::{AtlasBlend, Blend as Run};
        let atlas = crop_atlas();

        let mut batch = crate::hud::HudBatch::scratch([400, 300]);
        let crosshair = crate::hud_layout::crosshair(400, 300, Some(0.5), false);
        crate::hud_layout::paint(&mut batch, &atlas, &crosshair);
        assert_eq!(batch.runs(), [(0..18, Run::Invert)]);
        // The indicator's progress is 8 of 16 texels wide at (192, 159).
        let v = &batch.vertices[12..18];
        assert_eq!((v[0].pos, v[2].pos), ([192.0, 159.0], [200.0, 163.0]));
        assert_eq!((v[2].uv[0], v[2].uv[1]), (0.5, 1.0));

        let mut batch = crate::hud::HudBatch::scratch([400, 300]);
        let bar = BossBar {
            progress: 0.5,
            ..bars(1).remove(0)
        };
        let draws = boss_overlay(400, 300, &[bar], &font(), |_, _| true);
        crate::hud_layout::paint(&mut batch, &atlas, &sprites_only(draws));
        assert_eq!(batch.runs(), [(0..12, Run::Alpha)]);
        // Vanilla `Mth.lerpDiscrete(0.5, 0, 182)` is 91 texels of the 182 wide fill at (109, 12).
        let v = &batch.vertices[6..12];
        assert_eq!((v[0].pos, v[2].pos), ([109.0, 12.0], [200.0, 17.0]));
        assert_eq!((v[2].uv[0], v[2].uv[1]), (0.5, 1.0));

        use crate::ui::DrawRole::{Base, Overlay, Replacement};
        for role in [Base, Replacement, Overlay] {
            let invert = crate::hud_layout::gui_blend(crate::hud_layout::Blend::Crosshair);
            let alpha = crate::hud_layout::gui_blend(crate::hud_layout::Blend::Textured);
            assert_eq!(invert(role, Some(3)), Run::AtlasPage(3, AtlasBlend::Invert));
            assert_eq!(alpha(role, Some(3)), Run::AtlasPage(3, AtlasBlend::Alpha));
            assert_eq!(
                (invert(role, None), alpha(role, None)),
                (Run::Invert, Run::Alpha)
            );
        }
    }
}

#[cfg(test)]
mod subtitle_tests {
    use super::*;

    #[test]
    fn candidates_and_brightness() {
        let mut s = Subtitle {
            key: "a".into(),
            range: 16.0,
            played: vec![PlayedAt {
                location: [0.0, 0.0, 3.0],
                time: 1000,
            }],
            looping: false,
        };
        assert_eq!(s.brightness(s.played[0], 1.0, 1000), 255);
        assert_eq!(s.brightness(s.played[0], 1.0, 2500), 165);
        assert_eq!(s.brightness(s.played[0], 2.0, 2500), 210);
        assert_eq!(s.brightness(s.played[0], 1.0, 9000), 75);
        // Equally recent plays: the farthest in range wins.
        s.refresh([0.0, 0.0, 5.0], 1000);
        s.refresh([0.0, 0.0, 40.0], 1000);
        let best = s.best_candidate([0.0; 3]).unwrap();
        assert_eq!(best.location, [0.0, 0.0, 5.0]);
        s.purge_old_instances(3000.0, 4001);
        assert!(s.played.is_empty());
        assert!(!s.audible_from([0.0; 3]));
    }

    #[test]
    fn listening_follows_the_option() {
        let mut o = SubtitleOverlay::default();
        o.on_play(Some("a"), [0.0; 3], 16.0, false, 0);
        assert_eq!(o.subtitles.len(), 1);
        o.on_play(None, [0.0; 3], 16.0, false, 0);
        o.on_play(Some("a"), [1.0; 3], 16.0, false, 5);
        assert_eq!(o.subtitles.len(), 1);
        assert_eq!(o.subtitles[0].played.len(), 2);
        assert!(!o.listening());
    }
}

#[cfg(test)]
mod text_position_tests {
    use super::*;
    use crate::{font::Font, hud::Rect};
    use std::collections::HashMap;

    /// The missing-glyph metrics let these tests run without game assets.
    fn font() -> Font {
        Font::load(
            &sunrise_assets::resource_source::ResourceSource::default(),
            &HashMap::new(),
            &[],
            (1, 1),
            (0, 0),
            Rect {
                u0: 0.0,
                v0: 0.0,
                u1: 1.0,
                v1: 1.0,
                w: 1,
                h: 1,
            },
        )
    }

    fn held() -> HeldName {
        HeldName {
            item: "minecraft:stone".into(),
            hover_name: Text::literal("Stone"),
            rarity_color: 0xFFFF_FFFF,
            custom_name: false,
        }
    }

    fn text_top(draws: &[GuiDraw]) -> Option<i32> {
        draws.iter().find_map(|d| match d {
            GuiDraw::Text { y, .. } => Some(*y),
            _ => None,
        })
    }

    /// `Hud.extractSelectedItemName`: `guiHeight - 59`, then `+ 14` when the
    /// game mode cannot hurt the player. The health, food, air and mount rows
    /// above the hotbar never move it: with armor and a second row of hearts
    /// they reach 69 pixels, and the name stays where vanilla draws it.
    #[test]
    fn the_selected_item_name_sits_fifty_nine_above_the_bottom_edge() {
        let mut highlight = ToolHighlight {
            last: Some(held()),
            timer: 40,
            tip: None,
        };
        let f = font();
        let draws = highlight.draw(320, 240, true, &f, 0);
        assert_eq!(text_top(&draws), Some(240 - 59));
        // Creative and spectator add the fourteen pixels the experience bar
        // and the food row would have taken.
        let draws = highlight.draw(320, 240, false, &f, 0);
        assert_eq!(text_top(&draws), Some(240 - 59 + 14));
        // No timer, no name.
        highlight.timer = 0;
        assert!(highlight.draw(320, 240, true, &f, 0).is_empty());
    }

    /// A part's `highlight_tip` is drawn as it is in place of the styled
    /// name, centred on its own width; without one, a renamed item is italic.
    #[test]
    fn a_highlight_tip_is_drawn_in_place_of_the_name() {
        let f = font();
        let drawn = |highlight: &ToolHighlight| {
            highlight
                .draw(320, 240, true, &f, 0)
                .into_iter()
                .find_map(|d| match d {
                    GuiDraw::Text { text, x, .. } => Some((text, x)),
                    _ => None,
                })
                .unwrap()
        };
        let tip = Text::literal("Charge: 5");
        let mut highlight = ToolHighlight {
            last: Some(held()),
            timer: 40,
            tip: Some(tip.clone()),
        };
        assert_eq!(
            drawn(&highlight),
            (tip.clone(), (320 - width(&f, &tip)) / 2)
        );
        highlight.tip = None;
        let mut renamed = held();
        renamed.custom_name = true;
        highlight.last = Some(renamed.clone());
        assert_eq!(drawn(&highlight).0, renamed.styled());
    }

    /// `Hud.extractOverlayMessage`: the action bar and its text translate to
    /// `guiHeight - 68` and `-4`, again wherever the bars above the hotbar
    /// reach.
    #[test]
    fn the_action_bar_sits_sixty_eight_above_the_bottom_edge() {
        let mut titles = Titles::default();
        titles.set_overlay(Text::literal("Action bar"), false);
        let f = font();
        let draws = titles.overlay_message(320, 240, 0.0, &f, 0);
        let translate = draws.iter().find_map(|d| match d {
            GuiDraw::Push(ops) => ops.iter().find_map(|op| match op {
                PoseOp::Translate(_, y) => Some(*y),
                _ => None,
            }),
            _ => None,
        });
        assert_eq!(translate, Some((240 - 68) as f32));
        // The text is drawn four pixels below that origin, as vanilla's is.
        let relative = draws.iter().find_map(|d| match d {
            GuiDraw::Text { y, .. } => Some(*y),
            _ => None,
        });
        assert_eq!(relative, Some(-4));
    }

    #[test]
    fn title_times_wrap_without_panicking() {
        let mut titles = Titles::default();
        titles.set_times(i32::MAX, 10, 20);
        titles.set_title(Text::literal("Hi"));
        assert_eq!(titles.time, i32::MAX.wrapping_add(10).wrapping_add(20));

        titles.set_times(10, 20, 30);
        titles.set_title(Text::literal("Hi"));
        titles.set_times(i32::MAX, i32::MAX, 5);
        assert_eq!(titles.time, i32::MAX.wrapping_add(i32::MAX).wrapping_add(5));

        titles.time = 10;
        let _ = titles.title(320, 240, 0.0, &font(), 0);
    }
}

#[cfg(test)]
mod boss_bar_room_tests {
    use super::*;

    /// `BossHealthOverlay.extractRenderState` worked by hand: bars at y 12, 31, 50, 69, 88...,
    /// each 5 tall, until the next top reaches `guiHeight() / 3`.
    #[test]
    fn boss_bars_end_where_vanillas_overlay_stops() {
        assert_eq!(boss_bars_bottom(300, 0), 0);
        assert_eq!(boss_bars_bottom(300, 1), 17);
        assert_eq!(boss_bars_bottom(300, 2), 36);
        assert_eq!(boss_bars_bottom(300, 3), 55);
        // A third of 300 is 100: the fifth bar is the last (its next top would be 107).
        assert_eq!(boss_bars_drawn(300, 9), 5);
        assert_eq!(boss_bars_bottom(300, 9), 93);
        // A short view still draws the first.
        assert_eq!(boss_bars_bottom(60, 3), 17);
        // `guiHeight() / 3` is integer division: 152 / 3 = 50 stops at two, 153 / 3 = 51 not.
        assert_eq!(boss_bars_drawn(152, 3), 2);
        assert_eq!(boss_bars_drawn(153, 3), 3);
    }

    #[test]
    fn boss_bars_bottom_is_below_every_drawn_bar() {
        // The missing-glyph metrics: no game assets needed.
        let font = Font::load(
            &sunrise_assets::resource_source::ResourceSource::directory(
                "/nonexistent-sunrise-hud-test-resources".into(),
            ),
            &std::collections::HashMap::new(),
            &[],
            (1, 1),
            (0, 0),
            crate::hud::Rect {
                u0: 0.0,
                v0: 0.0,
                u1: 1.0,
                v1: 1.0,
                w: 1,
                h: 1,
            },
        );
        let bars: Vec<BossBar> = (0..6)
            .map(|_| BossBar {
                name: Text::literal(""),
                progress: 1.0,
                color: 0,
                overlay: 0,
            })
            .collect();
        for h in [60, 120, 152, 153, 240, 300, 600] {
            let bottom = boss_overlay(400, h, &bars, &font, |_, _| true)
                .iter()
                .filter_map(|d| match d {
                    GuiDraw::Sprite { y, h, .. } => Some(y + h),
                    _ => None,
                })
                .max();
            assert_eq!(bottom, Some(boss_bars_bottom(h, bars.len())), "height {h}");
        }
    }
}
#[cfg(test)]
mod backdrop_tests {
    use super::*;

    /// `GuiGraphicsExtractor.textWithBackdrop`: two pixels around the advance
    /// and the nine-pixel font line, independently of glyph-background drawing.
    #[test]
    fn the_backdrop_frames_the_text_by_two_pixels() {
        let mut out = Vec::new();
        text_with_backdrop(
            &mut out,
            Text::literal("X"),
            10,
            20,
            6,
            u32::MAX,
            0xFF00_0000,
        );
        let Some(GuiDraw::Fill { x0, y0, x1, y1, .. }) = out.first() else {
            panic!("a backdrop is a fill first");
        };
        assert_eq!((*x0, *y0, *x1, *y1), (8, 18, 18, 31));
    }
}

#[cfg(test)]
mod effect_order_tests {
    use super::*;

    fn icon(sort_order: i32, ambient: bool, duration: i32) -> EffectIcon {
        EffectIcon {
            id: "speed".to_owned(),
            beneficial: true,
            sort_order,
            ambient,
            duration,
            show_icon: true,
        }
    }

    /// Short effects order by their time left first and the sort order last; two long ones, or two
    /// ambient ones, order by the sort order alone.
    #[test]
    fn both_comparator_branches_use_the_sort_order() {
        assert_eq!(
            compare_effects(&icon(9, false, 100), &icon(1, false, 200)),
            Ordering::Less
        );
        assert_eq!(
            compare_effects(&icon(9, false, 100), &icon(1, false, 100)),
            Ordering::Greater
        );
        assert_eq!(
            compare_effects(&icon(9, false, 40_000), &icon(1, false, 50_000)),
            Ordering::Greater
        );
        assert_eq!(
            compare_effects(&icon(9, true, 100), &icon(1, true, 200)),
            Ordering::Greater
        );
    }

    /// The HUD lists the highest sort order nearest the corner, and the extremes of `i32` compare
    /// without wrapping.
    #[test]
    fn the_hud_lists_the_highest_sort_order_first() {
        let icons = [
            icon(i32::MIN, false, -1),
            icon(i32::MAX, false, -1),
            icon(0, false, -1),
        ];
        let corners: Vec<(i32, i32)> = effects(200, false, &icons)
            .iter()
            .filter_map(|d| match d {
                GuiDraw::Sprite { sprite, x, y, .. } if sprite == "hud/effect_background" => {
                    Some((*x, *y))
                }
                _ => None,
            })
            .collect();
        assert_eq!(corners, [(175, 1), (150, 1), (125, 1)]);
    }

    /// Warden darkness (`new MobEffectInstance(DARKNESS, 260, 0, false,
    /// false)`) shows neither particles nor its icon; a renewal that shows the
    /// icon turns it back on (`MobEffectInstance.update`).
    #[test]
    fn an_effect_without_particles_hides_its_icon() {
        use crate::effects::{EffectInstance, PlayerEffects, SavedEffect};
        let mut fx = PlayerEffects::default();
        fx.add(EffectInstance::new("darkness", 260, 0).with_flags(false, false));
        let darkness = fx.get("darkness").unwrap();
        // ClientboundUpdateMobEffectPacket: no ambient, particles or icon bit.
        assert_eq!(PlayerEffects::flags(darkness), 0);
        assert!(!EffectIcon::from(darkness).show_icon);
        assert!(fx.add(EffectInstance::new("darkness", 100, 0)));
        assert_eq!(PlayerEffects::flags(fx.get("darkness").unwrap()), 2 | 4);

        // Details keeps show_icon apart from show_particles.
        let mut speed = EffectInstance::new("speed", 100, 0);
        speed.show_icon = false;
        let mut fx = PlayerEffects::default();
        fx.add(speed);
        let saved = fx.saved();
        assert_eq!(
            saved,
            [SavedEffect {
                icon: false,
                ..SavedEffect::new("minecraft:speed", 100, 0)
            }]
        );
        let loaded = PlayerEffects::from_saved(&saved);
        assert_eq!(PlayerEffects::flags(loaded.get("speed").unwrap()), 2);
    }
}
