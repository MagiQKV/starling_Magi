//! Transient controller connection notices, drawn on `GuiCanvas` over both the HUD and screens.

use crate::canvas_kit::{self, HintRow, Plate};
use crate::pad_glyph::{self, Glyph};
use mod_api::GuiCanvas;
use std::time::{Duration, Instant};

/// Animation clock: `Real` advances with wall time; `Still` freezes animations (for deterministic
/// frame captures).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeClock {
    Real,
    Still,
}

#[derive(Clone, Copy, Debug)]
struct Stamp(Instant);

impl Stamp {
    fn now() -> Self {
        Self(Instant::now())
    }

    fn elapsed(self, clock: NoticeClock) -> Duration {
        match clock {
            NoticeClock::Real => self.0.elapsed(),
            NoticeClock::Still => Duration::ZERO,
        }
    }
}

/// Slide-in / slide-out animation matching vanilla's toast slide (`600ms`).
#[derive(Default)]
struct Slide {
    begun: bool,
    showing: bool,
    changed: Option<Stamp>,
    portion: f32,
}

impl Slide {
    const DURATION_SECS: f32 = 0.6;

    fn begun(&self) -> bool {
        self.begun
    }

    fn update_on(&mut self, clock: NoticeClock, want_shown: bool) -> (f32, bool) {
        if !self.begun {
            self.begun = true;
            self.showing = want_shown;
            self.changed = Some(Stamp::now());
            self.portion = 0.0;
            return (0.0, !want_shown);
        }
        if self.showing != want_shown {
            self.showing = want_shown;
            self.changed = Some(Stamp::now());
        }
        let elapsed = self.changed.map_or(0.0, |s| s.elapsed(clock).as_secs_f32());
        let progress = (elapsed / Self::DURATION_SECS).clamp(0.0, 1.0);
        // Smoothstep ease, matching `ToastInstance`'s ease.
        let eased = progress * progress * (3.0 - 2.0 * progress);
        self.portion = if self.showing { eased } else { 1.0 - eased };
        let finished = !self.showing && progress >= 1.0;
        (self.portion, finished)
    }
}

pub struct Notice {
    title: String,
    body: String,
    glyph: Option<Glyph>,
    raised: Option<Stamp>,
    slide: Slide,
}

impl Notice {
    pub fn new(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            body: body.into(),
            glyph: None,
            raised: None,
            slide: Slide::default(),
        }
    }

    /// A button shown before the body, in the glyphs of the controller it is about.
    pub fn with_glyph(mut self, glyph: Glyph) -> Self {
        self.glyph = Some(glyph);
        self
    }
}

/// The one connection notice over a player's view.
#[derive(Default)]
pub struct NoticeSlot {
    current: Option<Notice>,
}

impl NoticeSlot {
    /// Replace the last connection notice without restarting its slide.
    pub fn raise(&mut self, mut notice: Notice, _clock: NoticeClock) {
        notice.raised = Some(Stamp::now());
        if let Some(old) = &mut self.current {
            notice.slide = std::mem::take(&mut old.slide);
        }
        self.current = Some(notice);
    }

    /// What it shows now, for `/pad status`.
    pub fn showing(&self) -> Option<(&str, &str)> {
        self.current
            .as_ref()
            .map(|n| (n.title.as_str(), n.body.as_str()))
    }

    pub(crate) fn update(&mut self, clock: NoticeClock, shown_for: Duration) -> bool {
        let Some(notice) = &mut self.current else {
            return false;
        };
        let elapsed = notice.raised.map_or(Duration::ZERO, |at| at.elapsed(clock));
        let finished = if !notice.slide.begun() && elapsed > shown_for {
            true
        } else {
            notice.slide.update_on(clock, elapsed <= shown_for).1
        };
        if finished {
            self.current = None;
        }
        !finished
    }

    /// Draw the notice below `top` (GUI px, clear of boss bars).
    pub fn draw(
        &mut self,
        canvas: &mut dyn GuiCanvas,
        top: f32,
        clock: NoticeClock,
        shown_for: Duration,
        measure: &dyn Fn(&str) -> f32,
    ) {
        if !self.update(clock, shown_for) {
            return;
        }
        let Some(notice) = &self.current else {
            return;
        };
        let [w, _] = canvas.size();
        let width = |text: &str| measure(text).ceil();
        let max = (w - 24.0).min(260.0);
        let glyph = notice.glyph.map(|g| (g, pad_glyph::width(g) + 4.0));
        let indent = glyph.map_or(0.0, |g| g.1);
        let title = canvas_kit::ellipsize(&notice.title, max, &width);
        let lines: Vec<String> = canvas_kit::wrap(&notice.body, max - indent, &width)
            .iter()
            .map(|line| canvas_kit::ellipsize(line, max - indent, &width).into_owned())
            .collect();
        let inner = lines
            .iter()
            .map(|l| width(l) + indent)
            .fold(width(&title), f32::max);
        let (pw, ph) = (inner.min(max) + 16.0, 20.0 + 10.0 * lines.len() as f32);
        let px = ((w - pw) / 2.0).floor();
        let py = (top - (1.0 - notice.slide.portion) * (top + ph)).floor();
        canvas_kit::draw_plate(canvas, Plate::Notice, [px, py, pw, ph], 1.0);
        let tx = (px + (pw - width(&title)) / 2.0).floor();
        let _ = canvas.text(
            &mod_api::Text::literal(title.as_ref()),
            [tx, py + 6.0],
            0xFFFF_FFFF,
            true,
        );
        for (k, line) in lines.iter().enumerate() {
            let lx = (px + (pw - width(line) - indent) / 2.0).floor();
            let y = py + 18.0 + 10.0 * k as f32;
            match (k, glyph) {
                (0, Some((g, _))) => {
                    let row = HintRow::new([g], line.as_str());
                    canvas_kit::draw_hint(
                        canvas,
                        &row,
                        &canvas_kit::NOTICE_LOOK,
                        lx - 1.0,
                        y,
                        1.0,
                        measure,
                    );
                }
                _ => {
                    let _ = canvas.text(
                        &mod_api::Text::literal(line),
                        [lx + indent, y],
                        canvas_kit::NOTICE_LOOK.color,
                        false,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_holds_one_notice_however_many_are_raised() {
        let mut slot = NoticeSlot::default();
        for i in 0..50 {
            let title = i.to_string();
            slot.raise(Notice::new(&title, ""), NoticeClock::Real);
        }
        assert_eq!(slot.showing().map(|s| s.0), Some("49"));
    }

    #[test]
    fn a_reconnect_replaces_its_disconnect() {
        let mut slot = NoticeSlot::default();
        slot.raise(Notice::new("gone", ""), NoticeClock::Real);
        slot.raise(Notice::new("back", ""), NoticeClock::Real);
        assert_eq!(slot.showing().map(|s| s.0), Some("back"));
    }

    #[test]
    fn a_notice_raised_while_nothing_draws_is_gone_when_its_time_has_passed() {
        let mut slot = NoticeSlot::default();
        slot.raise(Notice::new("old", ""), NoticeClock::Real);
        std::thread::sleep(Duration::from_millis(2));
        assert!(!slot.update(NoticeClock::Real, Duration::ZERO));
        assert_eq!(slot.showing(), None);
    }

    #[test]
    fn under_the_still_clock_a_notice_stays_at_its_first_frame() {
        let mut slot = NoticeSlot::default();
        slot.raise(Notice::new("still", ""), NoticeClock::Still);
        let shown_for = Duration::from_millis(1);
        for pause in [5, 0, 0, 5] {
            std::thread::sleep(Duration::from_millis(pause));
            assert!(slot.update(NoticeClock::Still, shown_for));
        }
        assert_eq!(slot.current.as_ref().map(|n| n.slide.portion), Some(0.0));
    }

    #[test]
    fn a_notice_on_screen_stays_for_its_time_then_slides_out() {
        let mut slot = NoticeSlot::default();
        slot.raise(Notice::new("new", ""), NoticeClock::Real);
        assert!(slot.update(NoticeClock::Real, Duration::from_secs(60)));
        std::thread::sleep(Duration::from_millis(2));
        assert!(slot.update(NoticeClock::Real, Duration::ZERO));
        assert!(slot.showing().is_some());
    }
}
