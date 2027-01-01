//! `ToastManager`'s slide, shared by the game's toasts and the title
//! screens' system toasts.
use crate::hud::{HudAtlas, HudBatch};
use crate::text::Text;
use std::time::{Duration, Instant};

/// The clock every toast slides on (`Slide::update_on`): vanilla's real time (`Util.getMillis`),
/// or under `SUNRISE_STILL` one moment for the whole process. There a toast stays at its first
/// frame (off screen), never times out and its notes keep their colour, whatever the draws, the
/// level, `SetTime` or the title screen do: screenshots under the switch show no toast.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastClock {
    Real,
    Still,
}
impl ToastClock {
    /// The clock of a game whose `FixedStep::still` is `still`; a draw samples it once.
    pub fn of(still: bool) -> Self {
        if still { Self::Still } else { Self::Real }
    }
    /// This moment on the clock, to time a toast's life from (`ToastStamp::elapsed`).
    pub fn stamp(self) -> ToastStamp {
        match self {
            ToastClock::Real => ToastStamp::Real(Instant::now()),
            ToastClock::Still => ToastStamp::Still,
        }
    }
}

/// A moment on a `ToastClock`.
#[derive(Clone, Copy, Debug)]
pub enum ToastStamp {
    Real(Instant),
    Still,
}
impl ToastStamp {
    /// The time since this moment on `clock`: none on the still clock. `SUNRISE_STILL` is read
    /// once per process, so a stamp only meets the kind of clock it was taken on.
    pub fn elapsed(self, clock: ToastClock) -> Duration {
        match (self, clock) {
            (ToastStamp::Real(at), ToastClock::Real) => at.elapsed(),
            _ => Duration::ZERO,
        }
    }
}

/// `ToastManager.ToastInstance`: slides a toast in and out over 600 ms,
/// eased by the square, and counts how long it has been fully shown.
#[derive(Default)]
pub struct Slide {
    /// On the real clock, when it first updated; the times below are milliseconds since.
    pub origin: Option<Instant>,
    begun: bool,
    /// `animationStartTime`.
    start: i64,
    /// `becameFullyVisibleAt`.
    fully_at: i64,
    show: bool,
    /// `visiblePortion`: 0 off screen, 1 fully in.
    pub portion: f32,
    /// `fullyVisibleFor`.
    pub fully_for: i64,
}
impl Slide {
    pub const MS: i64 = 600;
    /// `ToastInstance.update` at `now`; `wants_show` is the toast's own
    /// update. The visibility it switched to (the sound to play), and whether
    /// it has finished sliding out.
    pub fn update(
        &mut self,
        now: i64,
        wants_show: impl FnOnce(i64) -> bool,
    ) -> (Option<bool>, bool) {
        let was = self.show;
        if !self.begun {
            self.begun = true;
            self.start = now;
            self.show = true;
        }
        if self.show && now - self.start <= Self::MS {
            self.fully_at = now;
        }
        self.fully_for = now - self.fully_at;
        let progress = ((now - self.start) as f32 / Self::MS as f32).clamp(0.0, 1.0);
        let progress = progress * progress;
        self.portion = if self.show { progress } else { 1.0 - progress };
        let wanted = wants_show(self.fully_for);
        if wanted != self.show {
            self.start = now - ((1.0 - self.portion) * Self::MS as f32) as i64;
            self.show = wanted;
        }
        let finished = !self.show && now - self.start > Self::MS;
        ((self.show != was).then_some(self.show), finished)
    }
    /// Whether it has updated (been drawn) at all.
    pub fn begun(&self) -> bool {
        self.begun
    }
    /// `update` on `clock`: at the real time since the first update; on the still clock the toast
    /// holds its first frame (`hold`).
    pub fn update_on(
        &mut self,
        clock: ToastClock,
        wants_show: impl FnOnce(i64) -> bool,
    ) -> (Option<bool>, bool) {
        match clock {
            ToastClock::Real => {
                let origin = *self.origin.get_or_insert_with(Instant::now);
                self.update(origin.elapsed().as_millis() as i64, wants_show)
            }
            ToastClock::Still => self.hold(wants_show),
        }
    }
    /// The still clock's update: no time passes, so the toast stays where its first frame put it
    /// (off screen) and has been shown for no time. A change of the wanted visibility still
    /// switches it and sounds, but moves nothing, and it never finishes.
    fn hold(&mut self, wants_show: impl FnOnce(i64) -> bool) -> (Option<bool>, bool) {
        let was = self.show;
        if !self.begun {
            self.begun = true;
            self.show = true;
        }
        self.fully_for = 0;
        self.show = wants_show(0);
        ((self.show != was).then_some(self.show), false)
    }
}

/// `SystemToast`: a yellow title over a white message (or the title alone,
/// lower down) on the system background. It stays until its display time
/// has passed since its last change, or until it is hidden.
pub struct SystemToast {
    pub slide: Slide,
    pub title: Text,
    pub message: Option<Text>,
    /// `changed`: the next update takes its time as `lastChanged`.
    changed: bool,
    last_changed: i64,
    force_hide: bool,
    /// `SystemToastId.displayTime`, in milliseconds.
    display_time: f64,
    /// The title's colour (`ChatFormatting.YELLOW` unless the text is styled).
    title_color: u32,
}
impl SystemToast {
    /// `SystemToastId.displayTime`'s default, in milliseconds.
    const DISPLAY_TIME: f64 = 5000.0;
    /// `SystemToastId.LOW_DISK_SPACE`'s and `UNSECURE_SERVER_WARNING`'s display time.
    pub const LONG_DISPLAY_TIME: f64 = 10000.0;
    pub fn new(title: Text, message: Option<Text>) -> Self {
        Self {
            slide: Slide::default(),
            title,
            message,
            changed: false,
            last_changed: 0,
            force_hide: false,
            display_time: Self::DISPLAY_TIME,
            title_color: crate::hud::rgba(255, 255, 0, 255),
        }
    }
    /// A toast of an id with its own display time (`new SystemToastId(displayTime)`).
    pub fn with_display_time(mut self, ms: f64) -> Self {
        self.display_time = ms;
        self
    }
    /// A title with its own colour (`Component.withStyle(ChatFormatting.RED)`).
    pub fn with_title_color(mut self, color: u32) -> Self {
        self.title_color = color;
        self
    }
    /// `reset`: new text, and the display time starts again.
    pub fn reset(&mut self, title: Text, message: Option<Text>) {
        self.title = title;
        self.message = message;
        self.changed = true;
    }
    pub fn display_time(&self) -> f64 {
        self.display_time
    }
    /// `addOrUpdate` on a toast that is still shown: `reset` to `other`'s text.
    pub fn reset_from(&mut self, other: SystemToast) {
        self.title_color = other.title_color;
        self.display_time = other.display_time;
        self.reset(other.title, other.message);
    }
    pub fn force_hide(&mut self) {
        self.force_hide = true;
    }
    /// `ToastInstance.update` with `SystemToast.update`, the display time
    /// scaled by the Notification Time option: the visibility it switched
    /// to (the sound to play), and whether it has slid out.
    pub fn update(&mut self, clock: ToastClock, multiplier: f64) -> (Option<bool>, bool) {
        self.slide.update_on(clock, |fully| {
            if std::mem::take(&mut self.changed) {
                self.last_changed = fully;
            }
            !self.force_hide
                && ((fully - self.last_changed) as f64) < self.display_time * multiplier
        })
    }
    /// `extractRenderState` at `y`, in from the right edge by the visible
    /// portion (`Toast.xPos`). The rectangle drawn, `[x, y, width, height]`.
    pub fn draw(&self, atlas: &HudAtlas, batch: &mut HudBatch, y: f32) -> [f32; 4] {
        let width = std::iter::once(&self.title)
            .chain(&self.message)
            .map(|line| atlas.font.width_text(line))
            .fold(0.0, f32::max)
            .ceil()
            .max(160.0)
            + 30.0;
        let x = batch.width - width * self.slide.portion;
        background(atlas, batch, x, y, width);
        self.draw_lines(
            atlas,
            batch,
            [x + 18.0, y],
            std::slice::from_ref(&self.title),
            self.message.as_slice(),
        );
        [x, y, width, 32.0]
    }

    /// `SystemToast.update` and `recalculateWidth` for a notification with wrapped text.
    pub fn layout(&self, atlas: &HudAtlas, has_icon: bool) -> SystemToastLayout {
        let wrap = |text: &Text| atlas.font.split_formatted(text, 200.0);
        let title = wrap(&self.title);
        let message = self.message.as_ref().map_or_else(Vec::new, wrap);
        let icon_indent = if has_icon { 12.0 } else { 0.0 };
        let width = title
            .iter()
            .chain(&message)
            .map(|line| atlas.font.width_text(line))
            .reduce(f32::max)
            .unwrap_or(200.0)
            .max(160.0)
            + 30.0
            + icon_indent;
        let height = 20 + 12 * (title.len() + message.len().max(1) - 1);
        SystemToastLayout {
            title,
            message,
            width,
            height,
            text_x: 18.0 + icon_indent,
        }
    }

    /// Draw the wrapped system toast; return its origin for the caller's icon.
    pub fn draw_wrapped(
        &self,
        layout: &SystemToastLayout,
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        slot: usize,
    ) -> [f32; 2] {
        let x = batch.width - layout.width * self.slide.portion;
        // Toast.yPos: the first slot index times the toast's rendered height.
        let y = slot as f32 * layout.height as f32;
        crate::ui::nine_slice(
            batch,
            atlas,
            "toast/system",
            x,
            y,
            layout.width,
            layout.height as f32,
            u32::MAX,
        );
        self.draw_lines(
            atlas,
            batch,
            [x + layout.text_x, y],
            &layout.title,
            &layout.message,
        );
        [x, y]
    }

    fn draw_lines(
        &self,
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        [x, y]: [f32; 2],
        title: &[Text],
        message: &[Text],
    ) {
        let mut y = y + if message.is_empty() { 12.0 } else { 7.0 };
        for (lines, color) in [(title, self.title_color), (message, u32::MAX)] {
            for line in lines {
                batch.text_styled(atlas, line, x, y, color, false);
                y += 12.0;
            }
        }
    }
}

/// The text and dimensions `SystemToast` computes at add or reset.
pub struct SystemToastLayout {
    title: Vec<Text>,
    message: Vec<Text>,
    width: f32,
    height: usize,
    text_x: f32,
}

impl SystemToastLayout {
    /// `Toast.occcupiedSlotCount`: one slot per 32 pixels of height, rounding up.
    pub fn slots(&self) -> usize {
        self.height.div_ceil(32)
    }

    /// The toast's `[width, height]` as drawn.
    pub fn size(&self) -> [f32; 2] {
        [self.width, self.height as f32]
    }
}

/// SystemToast's 32-pixel background keeps the notice icon and borders intact.
pub fn background(atlas: &HudAtlas, batch: &mut HudBatch, x: f32, y: f32, width: f32) {
    crate::ui::nine_slice(batch, atlas, "toast/system", x, y, width, 32.0, u32::MAX);
}

/// `NowPlayingToast`'s `musicNoteColorTick`, `lastMusicNoteColorChange` and
/// `musicNoteColor`: the notes change colour every 25 ms, while a song plays.
pub struct MusicNotes {
    tick: i32,
    last_change: Option<ToastStamp>,
    /// Opaque ARGB, white until the first change.
    pub color: u32,
}
impl Default for MusicNotes {
    fn default() -> Self {
        Self {
            tick: 0,
            last_change: None,
            color: u32::MAX,
        }
    }
}
impl MusicNotes {
    /// `NowPlayingToast.tickMusicNotes`, for a song that is playing, on the toasts' clock: the
    /// still clock never moves, so the notes keep their colour.
    pub fn tick(&mut self, clock: ToastClock) {
        if clock == ToastClock::Still {
            return;
        }
        if self
            .last_change
            .is_none_or(|at| at.elapsed(clock).as_millis() > 25)
        {
            self.tick += 1;
            self.last_change = Some(clock.stamp());
            self.color = music_note_color(self.tick);
        }
    }
}
/// `ColorLerper.getLerpedColor(Type.MUSIC_NOTE, tick)` as opaque ARGB: the
/// dye colours of `MUSIC_NOTE_COLORS` at 125 % (white is 0xE6E6E6), one per
/// 30 ticks, lerped in between.
fn music_note_color(tick: i32) -> u32 {
    // DyeColor ids of WHITE, LIGHT_GRAY, LIGHT_BLUE, BLUE, CYAN, GREEN, LIME,
    // YELLOW, ORANGE, PINK, RED and MAGENTA.
    const DYES: [usize; 12] = [0, 8, 3, 11, 9, 13, 5, 4, 1, 6, 14, 2];
    let rgb = |dye: usize| -> [i32; 3] {
        if dye == 0 {
            return [0xE6; 3];
        }
        let src = crate::mobs::render::DYE[dye];
        [16, 8, 0].map(|shift| (((src >> shift & 255) as f32 * 1.25).floor() as i32).clamp(0, 255))
    };
    let value = (tick / 30) as usize;
    let (from, to) = (
        rgb(DYES[value % DYES.len()]),
        rgb(DYES[(value + 1) % DYES.len()]),
    );
    let sub = (tick % 30) as f32 / 30.0;
    // ARGB.srgbLerp: Mth.lerpInt per channel.
    let lerp = |i: usize| (from[i] + (sub * (to[i] - from[i]) as f32).floor() as i32) as u32;
    0xFF00_0000 | lerp(0) << 16 | lerp(1) << 8 | lerp(2)
}

/// `NowPlayingToast` in its `ToastManager.ToastInstance`: it slides in from
/// the left edge at the top of the screen and goes out after five seconds
/// (scaled by the Notification Time option).
#[derive(Default)]
pub struct NowPlayingToast {
    pub title: Text,
    pub description: Option<Text>,
    slide: Slide,
    /// `updateToast`: `showToast` sets it, `onFinishedRendering` clears it.
    update_toast: bool,
    multiplier: f64,
    /// `wantedVisibility` is SHOW.
    wanted: bool,
    finished: bool,
}
impl NowPlayingToast {
    /// `ToastManager.showNowPlayingToast`: `resetToast`, then `showToast`.
    pub fn show(&mut self, multiplier: f64) {
        self.slide = Slide::default();
        self.finished = false;
        self.update_toast = true;
        self.multiplier = multiplier;
        self.wanted = true;
    }
    /// `ToastManager.hideNowPlayingToast`.
    pub fn hide(&mut self) {
        self.wanted = false;
    }
    /// `ToastInstance.update` with `NowPlayingToast.update`. `ToastManager`
    /// plays no visibility sound for this toast.
    pub fn update(&mut self, clock: ToastClock, song_playing: bool, notes: &mut MusicNotes) {
        let (update_toast, multiplier) = (self.update_toast, self.multiplier);
        let wanted = &mut self.wanted;
        let (_, finished) = self.slide.update_on(clock, |fully| {
            if update_toast {
                *wanted = (fully as f64) < 5000.0 * multiplier;
                if song_playing {
                    notes.tick(clock);
                }
            }
            *wanted
        });
        if finished && !self.finished {
            self.update_toast = false;
        }
        self.finished = finished;
    }
    /// `ToastInstance.extractRenderState` with `Toast.xPos`: nothing once it
    /// has slid out.
    pub fn draw(&self, atlas: &HudAtlas, batch: &mut HudBatch, notes: &MusicNotes) {
        if self.finished {
            return;
        }
        let width = Self::width(atlas, &self.title).max(
            self.description
                .as_ref()
                .map_or(0.0, |text| Self::width(atlas, text)),
        );
        let x = width * self.slide.portion - width;
        draw_now_playing_text(
            atlas,
            batch,
            [x, width],
            &self.title,
            self.description.as_ref(),
            notes.color,
        );
    }
    /// `NowPlayingToast.getWidth`.
    fn width(atlas: &HudAtlas, song: &Text) -> f32 {
        30.0 + atlas.font.width_text(song).ceil() + 7.0
    }
}
/// `NowPlayingToast.extractToast` at `x` on the top row: the background, the
/// music notes in `notes` (ARGB) and the song's name in light grey.
pub fn draw_now_playing(atlas: &HudAtlas, batch: &mut HudBatch, x: f32, song: &Text, notes: u32) {
    let width = NowPlayingToast::width(atlas, song);
    draw_now_playing_text(atlas, batch, [x, width], song, None, notes);
}
fn draw_now_playing_text(
    atlas: &HudAtlas,
    batch: &mut HudBatch,
    placement: [f32; 2],
    title: &Text,
    description: Option<&Text>,
    notes: u32,
) {
    let [x, width] = placement;
    // `toast/now_playing`: a nine slice of 160 by 32 with a border of 4, here 30 high.
    crate::ui::nine_slice(
        batch,
        atlas,
        "toast/now_playing",
        x,
        0.0,
        width,
        30.0,
        u32::MAX,
    );
    crate::ui::nine_slice(
        batch,
        atlas,
        "icon/music_notes",
        x + 7.0,
        7.0,
        16.0,
        16.0,
        crate::mobs::render::abgr(notes & 0x00FF_FFFF),
    );
    // DyeColor.LIGHT_GRAY.getTextColor, at 15 - 9 / 2.
    batch.text_styled(
        atlas,
        title,
        x + 30.0,
        if description.is_some() { 5.0 } else { 11.0 },
        0xFFD3_D3D3,
        true,
    );
    if let Some(description) = description {
        batch.text_styled(atlas, description, x + 30.0, 17.0, 0xFFD3_D3D3, true);
    }
}

/// `ChatFormatting.RED`.
fn red() -> u32 {
    crate::hud::rgba(255, 85, 85, 255)
}

/// `SystemToast.onLowDiskSpace` (`SystemToastId.LOW_DISK_SPACE`: ten seconds).
pub fn low_disk_space_toast() -> SystemToast {
    SystemToast::new(
        Text::tr("chunk.toast.lowDiskSpace", &[]),
        Some(Text::tr("chunk.toast.lowDiskSpace.description", &[])),
    )
    .with_display_time(SystemToast::LONG_DISPLAY_TIME)
}

fn chunk_toast(key: &str, x: i32, z: i32) -> SystemToast {
    // `Component.translationArg(ChunkPos)` is `ChunkPos.toString`.
    let pos = format!("[{x}, {z}]");
    SystemToast::new(
        Text::tr(key, &[&pos]),
        Some(Text::tr("chunk.toast.checkLog", &[])),
    )
    .with_title_color(red())
}

/// `SystemToast.onChunkLoadFailure`.
pub fn load_failure_toast(x: i32, z: i32) -> SystemToast {
    chunk_toast("chunk.toast.loadFailure", x, z)
}

/// `SystemToast.onChunkSaveFailure`.
pub fn save_failure_toast(x: i32, z: i32) -> SystemToast {
    chunk_toast("chunk.toast.saveFailure", x, z)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn low_disk_space_toast_stays_ten_seconds() {
        let toast = low_disk_space_toast();
        assert_eq!(toast.display_time(), 10000.0);
        assert_eq!(load_failure_toast(0, 0).display_time(), 5000.0);
    }

    /// Every toast's state that a frame reads.
    fn state(toast: &SystemToast, notes: &MusicNotes) -> (f32, i64, u32) {
        (toast.slide.portion, toast.slide.fully_for, notes.color)
    }

    #[test]
    fn under_the_still_clock_sparse_and_dense_draws_leave_every_toast_as_it_was() {
        // SUNRISE_STILL: a toast drawn three times with real time passing between, and one drawn
        // three hundred times back to back, are in the same state: their first frame, off
        // screen, never timed out, the notes their first colour.
        let run = |draws: usize, pause: Duration| {
            let mut toast = SystemToast::new(Text::literal("Saved"), None);
            let mut notes = MusicNotes::default();
            let mut results = Vec::new();
            for _ in 0..draws {
                results.push(toast.update(ToastClock::Still, 1.0));
                notes.tick(ToastClock::Still);
                std::thread::sleep(pause);
            }
            (state(&toast, &notes), results[0], results.last().copied())
        };
        let sparse = run(3, Duration::from_millis(30));
        let dense = run(300, Duration::ZERO);
        assert_eq!(sparse.0, dense.0);
        assert_eq!(sparse.0, (0.0, 0, MusicNotes::default().color));
        // It sounds once, on its first draw, and never finishes.
        assert_eq!(
            (sparse.1, dense.1),
            ((Some(true), false), (Some(true), false))
        );
        assert_eq!(
            (sparse.2, dense.2),
            (Some((None, false)), Some((None, false)))
        );
    }

    #[test]
    fn a_reversal_on_the_still_clock_switches_the_toast_where_it_is() {
        let mut slide = Slide::default();
        assert_eq!(
            slide.update_on(ToastClock::Still, |_| true),
            (Some(true), false)
        );
        // Hidden, then shown again, at the same moment: it sounds each change and stays put.
        assert_eq!(
            slide.update_on(ToastClock::Still, |_| false),
            (Some(false), false)
        );
        assert_eq!(slide.portion, 0.0);
        assert_eq!(slide.update_on(ToastClock::Still, |_| false), (None, false));
        assert_eq!(
            slide.update_on(ToastClock::Still, |_| true),
            (Some(true), false)
        );
        assert_eq!(slide.update_on(ToastClock::Still, |_| true), (None, false));
        assert_eq!(slide.portion, 0.0);
    }

    #[test]
    fn normal_play_slides_toasts_on_real_time() {
        let mut real = Slide::default();
        real.update_on(ToastClock::Real, |_| true);
        std::thread::sleep(Duration::from_millis(60));
        real.update_on(ToastClock::Real, |_| true);
        assert!(real.portion > 0.0, "{}", real.portion);
        let mut notes = MusicNotes::default();
        notes.tick(ToastClock::Real);
        assert_ne!(
            notes.color,
            MusicNotes::default().color,
            "the notes change colour"
        );
    }

    #[test]
    fn high_res_toast_backgrounds_keep_logical_gui_sizes() {
        let mut atlas =
            HudAtlas::build(&sunrise_assets::resource_source::ResourceSource::directory(
                "/nonexistent/sunrise-test-assets".into(),
            ))
            .unwrap();
        let unit = |w, h| crate::hud::Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            w,
            h,
        };
        atlas.gui.insert(
            "toast/system".into(),
            crate::hud::GuiSprite::Present {
                rect: unit(640, 256),
                scaling: Some(crate::ui::Scaling::NineSlice(crate::ui::NineSlice {
                    width: 160,
                    height: 64,
                    border: [17, 30, 4, 4],
                    stretch_inner: false,
                })),
            },
        );
        atlas.gui.insert(
            "toast/now_playing".into(),
            crate::hud::GuiSprite::Present {
                rect: unit(640, 128),
                scaling: Some(crate::ui::Scaling::NineSlice(crate::ui::NineSlice {
                    width: 160,
                    height: 32,
                    border: [4, 4, 4, 4],
                    stretch_inner: false,
                })),
            },
        );
        atlas.gui.insert(
            "icon/music_notes".into(),
            crate::hud::GuiSprite::Present {
                rect: crate::hud::Rect {
                    u0: 0.25,
                    v0: 0.0,
                    u1: 0.5,
                    v1: 1.0,
                    w: 64,
                    h: 64,
                },
                scaling: None,
            },
        );
        let mut batch = HudBatch::scratch([400, 300]);
        background(&atlas, &mut batch, 10.0, 20.0, 200.0);
        let max_x = batch
            .vertices
            .iter()
            .map(|v| v.pos[0])
            .fold(f32::NEG_INFINITY, f32::max);
        let max_y = batch
            .vertices
            .iter()
            .map(|v| v.pos[1])
            .fold(f32::NEG_INFINITY, f32::max);
        assert_eq!((max_x, max_y), (210.0, 52.0));
        let tl = &batch.vertices[0..6];
        assert_eq!(
            (tl[2].pos[0] - tl[0].pos[0], tl[2].pos[1] - tl[0].pos[1]),
            (17.0, 16.0)
        );
        assert!((tl[2].uv[0] - 17.0 / 160.0).abs() < 1e-6);
        assert!((tl[2].uv[1] - 16.0 / 64.0).abs() < 1e-6);

        let mut np = HudBatch::scratch([400, 300]);
        draw_now_playing(&atlas, &mut np, 5.0, &Text::literal("Track"), u32::MAX);
        let bg_max_y = np
            .vertices
            .iter()
            .filter(|v| v.text == 0)
            .map(|v| v.pos[1])
            .fold(f32::NEG_INFINITY, f32::max);
        assert_eq!(bg_max_y, 30.0);
        let icon = np
            .vertices
            .as_chunks::<6>()
            .0
            .iter()
            .find(|q| q[0].text == 0 && (q[0].uv[0] - 0.25).abs() < 1e-5)
            .expect("music note icon quad");
        assert_eq!(
            (
                icon[2].pos[0] - icon[0].pos[0],
                icon[2].pos[1] - icon[0].pos[1]
            ),
            (16.0, 16.0)
        );
    }
}
