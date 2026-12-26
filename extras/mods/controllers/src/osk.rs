//! The on-screen keyboard a controller types with in focus mode: a QWERTY grid and a symbols
//! grid in Sunrise's design language, moved over with the D-pad or stick.
//! A types the key, X deletes, Y is a space, Start is the Done key, B closes it.
//! A field of many lines (a book's page, a sign) gets a New Line key, so Done never makes a line.
//! Over chat, RT is Tab (fill in the suggestion, again for the next) and the right stick moves
//! through the suggestions.

use crate::canvas_kit::{self, HintRow, colour, palette};
use crate::gamepad::{Button, MenuJob};
use crate::pad_glyph::{Glyph, Glyphs};
use mod_api::client::hud_layout::PoseOp;
use mod_api::{ClientHost, GuiCanvas, Text};

/// What a key press does to the focused field.
#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    Text(String),
    Backspace,
    /// The Enter key: a new line on a field of many lines.
    Enter,
    /// The typing is done: the field's own Done (a book's, a sign's), or Enter on a field of
    /// one line.
    Done,
    /// Tab: fill in the selected suggestion (vanilla's `CommandSuggestions`), again for the next.
    Complete,
    /// Up and Down: the suggestion before or after (or chat's history, as the arrow keys).
    Previous,
    Next,
    /// The keyboard closes; the field keeps its text.
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Key {
    Char(char),
    Shift,
    Layer,
    Space,
    Backspace,
    NewLine,
    Done,
}

/// A row of keys and their widths in key units (every row is 10 wide).
type Row = &'static [(Key, f32)];

const fn c(ch: char) -> (Key, f32) {
    (Key::Char(ch), 1.0)
}
const BOTTOM: Row = &[
    (Key::Shift, 1.5),
    (Key::Layer, 1.5),
    (Key::Space, 4.0),
    (Key::Backspace, 1.5),
    (Key::Done, 1.5),
];
const BOTTOM_LINES: Row = &[
    (Key::Shift, 1.5),
    (Key::Layer, 1.5),
    (Key::Space, 2.5),
    (Key::NewLine, 1.5),
    (Key::Backspace, 1.5),
    (Key::Done, 1.5),
];
const LETTERS: [Row; 5] = [
    &[
        c('1'),
        c('2'),
        c('3'),
        c('4'),
        c('5'),
        c('6'),
        c('7'),
        c('8'),
        c('9'),
        c('0'),
    ],
    &[
        c('q'),
        c('w'),
        c('e'),
        c('r'),
        c('t'),
        c('y'),
        c('u'),
        c('i'),
        c('o'),
        c('p'),
    ],
    &[
        c('a'),
        c('s'),
        c('d'),
        c('f'),
        c('g'),
        c('h'),
        c('j'),
        c('k'),
        c('l'),
        c('\''),
    ],
    &[
        c('z'),
        c('x'),
        c('c'),
        c('v'),
        c('b'),
        c('n'),
        c('m'),
        c(','),
        c('.'),
        c('-'),
    ],
    BOTTOM,
];
const SYMBOLS: [Row; 5] = [
    &[
        c('!'),
        c('@'),
        c('#'),
        c('$'),
        c('%'),
        c('^'),
        c('&'),
        c('*'),
        c('('),
        c(')'),
    ],
    &[
        c('/'),
        c('\\'),
        c('_'),
        c('='),
        c('+'),
        c('['),
        c(']'),
        c('{'),
        c('}'),
        c('|'),
    ],
    &[
        c(';'),
        c(':'),
        c('"'),
        c('<'),
        c('>'),
        c('?'),
        c('~'),
        c('`'),
        c('§'),
        c('°'),
    ],
    &[
        c('é'),
        c('è'),
        c('à'),
        c('ç'),
        c('ù'),
        c('ü'),
        c('ö'),
        c('ä'),
        c('ß'),
        c('ñ'),
    ],
    BOTTOM,
];
const LETTERS_LINES: [Row; 5] = [LETTERS[0], LETTERS[1], LETTERS[2], LETTERS[3], BOTTOM_LINES];
const SYMBOLS_LINES: [Row; 5] = [SYMBOLS[0], SYMBOLS[1], SYMBOLS[2], SYMBOLS[3], BOTTOM_LINES];

const HINT_SEP: &str = "   ";
const STICK_PICK: f32 = 0.6;
const STICK_REST: f32 = 0.3;

fn wrap_hints(
    items: impl IntoIterator<Item = String>,
    width: f32,
    measure: impl Fn(&str) -> f32,
) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut sealed = false;
    for item in items {
        if measure(&item) > width {
            let mut line = String::new();
            let mut words = item.split(' ').filter(|w| !w.is_empty());
            let first = match (words.next(), words.next()) {
                (Some(glyph), Some(word)) => vec![format!("{glyph} {word}")],
                (Some(glyph), None) => vec![glyph.to_owned()],
                _ => Vec::new(),
            };
            for word in first.into_iter().chain(words.map(str::to_owned)) {
                let word = word.as_str();
                if !line.is_empty() && measure(&format!("{line} {word}")) > width {
                    lines.push(std::mem::take(&mut line));
                }
                if !line.is_empty() {
                    line.push(' ');
                }
                line.push_str(word);
            }
            lines.push(line);
            sealed = true;
            continue;
        }
        match lines.last_mut() {
            Some(line) if !sealed && measure(&format!("{line}{HINT_SEP}{item}")) <= width => {
                line.push_str(HINT_SEP);
                line.push_str(&item);
            }
            _ => lines.push(item),
        }
        sealed = false;
    }
    lines
}

/// The keyboard's state while open.
#[derive(Clone, Debug, PartialEq)]
pub struct Keyboard {
    row: usize,
    col: usize,
    symbols: bool,
    shift: bool,
    caps: bool,
    lines: bool,
    stick_out: bool,
}

impl Default for Keyboard {
    fn default() -> Self {
        Self {
            row: 1,
            col: 0,
            symbols: false,
            shift: false,
            caps: false,
            lines: false,
            stick_out: false,
        }
    }
}

impl Keyboard {
    pub fn new(lines: bool) -> Self {
        Self {
            lines,
            ..Self::default()
        }
    }

    fn rows(&self) -> &'static [Row; 5] {
        match (self.symbols, self.lines) {
            (false, false) => &LETTERS,
            (true, false) => &SYMBOLS,
            (false, true) => &LETTERS_LINES,
            (true, true) => &SYMBOLS_LINES,
        }
    }

    pub fn stick(&mut self, y: f32, suggests: bool) -> Option<Output> {
        if self.stick_out {
            self.stick_out = y.abs() >= STICK_REST;
            return None;
        }
        if !suggests || y.abs() < STICK_PICK {
            return None;
        }
        self.stick_out = true;
        Some(if y > 0.0 {
            Output::Previous
        } else {
            Output::Next
        })
    }

    fn span(row: Row, col: usize) -> (f32, f32) {
        let left: f32 = row[..col].iter().map(|k| k.1).sum();
        (left, row[col].1)
    }

    fn key(&self) -> Key {
        self.rows()[self.row][self.col].0
    }

    pub fn step(&mut self, button: Button) {
        let rows = self.rows();
        let row = rows[self.row];
        match button {
            Button::DPadLeft => self.col = (self.col + row.len() - 1) % row.len(),
            Button::DPadRight => self.col = (self.col + 1) % row.len(),
            Button::DPadUp | Button::DPadDown => {
                let (left, width) = Self::span(row, self.col);
                let centre = left + width / 2.0;
                self.row = if button == Button::DPadUp {
                    (self.row + rows.len() - 1) % rows.len()
                } else {
                    (self.row + 1) % rows.len()
                };
                let next = rows[self.row];
                self.col = (0..next.len())
                    .find(|&i| {
                        let (l, w) = Self::span(next, i);
                        centre < l + w
                    })
                    .unwrap_or(next.len() - 1);
            }
            _ => {}
        }
    }

    fn letter(&self, ch: char) -> String {
        if self.shift || self.caps {
            ch.to_uppercase().collect()
        } else {
            ch.to_string()
        }
    }

    pub fn press(&mut self) -> Option<Output> {
        match self.key() {
            Key::Char(ch) => {
                let text = self.letter(ch);
                self.shift = false;
                Some(Output::Text(text))
            }
            Key::Shift => {
                (self.shift, self.caps) = match (self.shift, self.caps) {
                    (false, false) => (true, false),
                    (true, false) => (false, true),
                    _ => (false, false),
                };
                None
            }
            Key::Layer => {
                self.symbols = !self.symbols;
                self.col = self.col.min(self.rows()[self.row].len() - 1);
                None
            }
            Key::Space => Some(Output::Text(" ".into())),
            Key::Backspace => Some(Output::Backspace),
            Key::NewLine => Some(Output::Enter),
            Key::Done => Some(Output::Done),
        }
    }

    pub fn button(&mut self, button: Button, suggests: bool) -> Option<Output> {
        match MenuJob::of(button) {
            Some(MenuJob::Confirm) => self.press(),
            Some(MenuJob::Alternate) => Some(Output::Backspace),
            Some(MenuJob::Extra) => Some(Output::Text(" ".into())),
            Some(MenuJob::Start) => Some(Output::Done),
            Some(MenuJob::GroupNext) if suggests => Some(Output::Complete),
            Some(MenuJob::Back) => Some(Output::Close),
            Some(MenuJob::LeftStick | MenuJob::GroupPrev) => {
                self.shift = !self.shift;
                None
            }
            Some(MenuJob::PageNext | MenuJob::PagePrev) => {
                self.symbols = !self.symbols;
                self.col = self.col.min(self.rows()[self.row].len() - 1);
                None
            }
            _ if matches!(
                button,
                Button::DPadUp | Button::DPadDown | Button::DPadLeft | Button::DPadRight
            ) =>
            {
                self.step(button);
                None
            }
            _ => None,
        }
    }

    fn hint_lines(
        host: &dyn ClientHost,
        glyphs: Glyphs,
        width: f32,
        suggests: bool,
    ) -> Vec<String> {
        let complete = suggests.then(|| {
            (
                MenuJob::GroupNext,
                canvas_kit::tr_or(host, "sunrise.osk.complete", "Complete"),
            )
        });
        let hints = [
            Some((
                MenuJob::Confirm,
                canvas_kit::tr_or(host, "sunrise.osk.type", "Type"),
            )),
            Some((
                MenuJob::Alternate,
                canvas_kit::tr_or(host, "sunrise.osk.delete", "Delete"),
            )),
            Some((
                MenuJob::Extra,
                canvas_kit::tr_or(host, "sunrise.osk.space", "Space"),
            )),
            Some((
                MenuJob::GroupPrev,
                canvas_kit::tr_or(host, "sunrise.osk.shift", "Shift"),
            )),
            complete,
            Some((
                MenuJob::PageNext,
                canvas_kit::tr_or(host, "sunrise.osk.symbols", "Symbols"),
            )),
            Some((MenuJob::Start, canvas_kit::tr_or(host, "gui.done", "Done"))),
            Some((
                MenuJob::Back,
                canvas_kit::tr_or(host, "sunrise.osk.close", "Close"),
            )),
        ];
        let items = hints
            .into_iter()
            .flatten()
            .map(|(job, what)| HintRow::new([Glyph::menu(job, glyphs)], what).text());
        wrap_hints(items, width, |line| canvas_kit::text_width(host, line))
    }

    /// Draw the keyboard across the bottom of the screen, or the top when the field is in the
    /// lower half. Scales down cleanly when the GUI viewport is narrow.
    pub fn draw(
        &self,
        host: &dyn ClientHost,
        canvas: &mut dyn GuiCanvas,
        at_top: bool,
        glyphs: Glyphs,
        suggests: bool,
    ) {
        let [view_w, view_h] = canvas.size();
        const PAD: f32 = 6.0;
        const GAP: f32 = 3.0;
        const KEY_H: f32 = 19.0;
        const HINT_GAP: f32 = 5.0;
        const HINT_LINE_H: f32 = 11.0;
        const LABEL_PAD: f32 = 2.0;

        let panel_w = (view_w - 16.0).clamp(160.0, 290.0);
        let keys_w = panel_w - 2.0 * PAD;
        let unit = (keys_w - 9.0 * GAP) / 10.0;
        let hints = Self::hint_lines(host, glyphs, keys_w, suggests);
        let keys_h = 5.0 * KEY_H + 4.0 * GAP;
        let panel_h = PAD + keys_h + HINT_GAP + hints.len() as f32 * HINT_LINE_H + PAD;
        let px = ((view_w - panel_w) / 2.0).floor();
        let py = if at_top {
            8.0
        } else {
            (view_h - panel_h - 8.0).max(8.0)
        };
        let x0 = px + PAD;
        let y0 = py + PAD;

        canvas_kit::fill_rounded(
            canvas,
            [px, py, panel_w, panel_h],
            4.0,
            colour(palette::PAGE, 240),
        );
        canvas_kit::stroke_rect(
            canvas,
            [px, py, panel_w, panel_h],
            colour(palette::BORDER, 255),
        );

        for (r, row) in self.rows().iter().enumerate() {
            let y = y0 + r as f32 * (KEY_H + GAP);
            for (i, (key, units)) in row.iter().enumerate() {
                let (left, _) = Self::span(row, i);
                let x = x0 + left * (unit + GAP);
                let w = units * unit + (units - 1.0) * GAP;
                let focused = r == self.row && i == self.col;
                let lit = matches!(key, Key::Shift) && (self.shift || self.caps)
                    || matches!(key, Key::Layer) && self.symbols;
                let (plate, ink) = if focused {
                    (colour(palette::LIT, 255), colour(palette::ON_ACCENT, 255))
                } else if lit {
                    (colour(palette::HOVER, 255), colour(palette::TEXT, 255))
                } else {
                    (colour(palette::RAISED, 255), colour(palette::TEXT, 255))
                };
                canvas_kit::fill_rounded(canvas, [x, y, w, KEY_H], 2.0, plate);
                let label = match key {
                    Key::Char(ch) => self.letter(*ch),
                    Key::Shift if self.caps => "CAPS".into(),
                    Key::Shift => canvas_kit::tr_or(host, "sunrise.osk.shift", "Shift"),
                    Key::Layer if self.symbols => "abc".into(),
                    Key::Layer => "&123".into(),
                    Key::Space => canvas_kit::tr_or(host, "sunrise.osk.space", "Space"),
                    Key::Backspace => canvas_kit::tr_or(host, "sunrise.osk.delete", "Delete"),
                    Key::NewLine => canvas_kit::tr_or(host, "sunrise.osk.new_line", "New Line"),
                    Key::Done => canvas_kit::tr_or(host, "gui.done", "Done"),
                };
                let room = (w - 2.0 * LABEL_PAD).max(4.0);
                let lw = canvas_kit::text_width(host, &label);
                let scale = if lw > room && lw > 0.0 {
                    (room / lw).clamp(0.5, 1.0)
                } else {
                    1.0
                };
                let tx = x + ((w - lw * scale) / 2.0).floor();
                let ty = y + ((KEY_H - 8.0 * scale) / 2.0).floor();
                if (scale - 1.0).abs() < 1e-3 {
                    let _ = canvas.text(&Text::literal(&label), [tx, ty], ink, false);
                } else {
                    let _ = canvas.scope(
                        &[PoseOp::Translate(tx, ty), PoseOp::Scale(scale, scale)],
                        None,
                        &mut |c| c.text(&Text::literal(&label), [0.0, 0.0], ink, false),
                    );
                }
            }
        }

        let top = y0 + keys_h + HINT_GAP;
        let muted = colour(palette::BACKDROP_MUTED, 255);
        for (i, line) in hints.iter().enumerate() {
            let lw = canvas_kit::text_width(host, line);
            let scale = if lw > keys_w && lw > 0.0 {
                (keys_w / lw).clamp(0.5, 1.0)
            } else {
                1.0
            };
            let tx = x0 + ((keys_w - lw * scale) / 2.0).floor();
            let ty = top + i as f32 * HINT_LINE_H;
            if (scale - 1.0).abs() < 1e-3 {
                let _ = canvas.text(&Text::literal(line), [tx, ty], muted, false);
            } else {
                let _ = canvas.scope(
                    &[PoseOp::Translate(tx, ty), PoseOp::Scale(scale, scale)],
                    None,
                    &mut |c| c.text(&Text::literal(line), [0.0, 0.0], muted, false),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_ten_units_wide() {
        for rows in [&LETTERS, &SYMBOLS] {
            for row in rows {
                let units: f32 = row.iter().map(|k| k.1).sum();
                assert_eq!(units, 10.0);
            }
        }
    }

    #[test]
    fn types_shifts_and_moves() {
        let mut k = Keyboard::default();
        assert_eq!(k.press(), Some(Output::Text("q".into())));
        k.step(Button::DPadRight);
        k.button(Button::LeftTrigger, false);
        assert_eq!(k.press(), Some(Output::Text("W".into())));
        assert_eq!(k.press(), Some(Output::Text("w".into())), "one-shot shift");
        k.col = 0;
        k.step(Button::DPadLeft);
        assert_eq!(k.press(), Some(Output::Text("p".into())));
        k.step(Button::DPadDown);
        k.step(Button::DPadDown);
        k.step(Button::DPadDown);
        assert_eq!(k.press(), Some(Output::Done));
        k.col = 2;
        assert_eq!(k.press(), Some(Output::Text(" ".into())));
        k.step(Button::DPadUp);
        assert_eq!(k.press(), Some(Output::Text("n".into())));
        k.row = 0;
        k.col = 0;
        k.step(Button::DPadUp);
        assert_eq!(k.key(), Key::Shift);
        k.press();
        k.press();
        k.row = 1;
        k.col = 0;
        assert_eq!(k.press(), Some(Output::Text("Q".into())));
        assert_eq!(k.press(), Some(Output::Text("Q".into())));
        k.button(Button::RightBumper, false);
        assert_eq!(k.press(), Some(Output::Text("/".into())));
        assert_eq!(k.button(Button::West, false), Some(Output::Backspace));
        assert_eq!(k.button(Button::East, false), Some(Output::Close));
        assert_eq!(k.button(Button::Start, false), Some(Output::Done));
        assert_eq!(k.button(Button::RightTrigger, false), None);
        assert_eq!(k.stick(1.0, false), None);
    }

    #[test]
    fn many_lines_have_a_new_line_key_and_done_still_finishes() {
        let mut k = Keyboard::new(true);
        for _ in 0..3 {
            k.step(Button::DPadDown);
        }
        k.col = k.rows()[4].len() - 1;
        assert_eq!(k.press(), Some(Output::Done));
        k.step(Button::DPadLeft);
        k.step(Button::DPadLeft);
        assert_eq!(k.press(), Some(Output::Enter));
        assert_eq!(k.button(Button::Start, false), Some(Output::Done));
        k.button(Button::RightBumper, false);
        assert_eq!(k.press(), Some(Output::Enter));
    }

    #[test]
    fn hints_wrap_to_the_panel_in_order() {
        let items = || ["A Type", "X Delete", "Y Space", "B Close"].map(String::from);
        let measure = |s: &str| s.chars().count() as f32;
        assert_eq!(
            wrap_hints(items(), 100.0, measure),
            ["A Type   X Delete   Y Space   B Close"]
        );
        assert_eq!(
            wrap_hints(items(), 20.0, measure),
            ["A Type   X Delete", "Y Space   B Close"]
        );
        assert_eq!(
            wrap_hints(items(), 3.0, measure),
            ["A Type", "X Delete", "Y Space", "B Close"]
        );
    }

    #[test]
    fn a_hint_wider_than_the_panel_breaks_at_its_spaces() {
        let measure = |s: &str| s.chars().count() as f32;
        let items = ["A Type", "RT Fill in the next one", "B Close"].map(String::from);
        assert_eq!(
            wrap_hints(items, 10.0, measure),
            ["A Type", "RT Fill in", "the next", "one", "B Close"]
        );
        let items = ["RT Fill in the next one", "B Go"].map(String::from);
        assert_eq!(
            wrap_hints(items, 16.0, measure),
            ["RT Fill in the", "next one", "B Go"]
        );
        let items = ["A Type", "X Unaussprechlich gross"].map(String::from);
        assert_eq!(
            wrap_hints(items, 10.0, measure),
            ["A Type", "X Unaussprechlich", "gross"]
        );
    }

    #[test]
    fn suggestions_take_rt_and_one_pick_per_push_of_the_right_stick() {
        let mut k = Keyboard::default();
        assert_eq!(k.button(Button::RightTrigger, true), Some(Output::Complete));
        assert_eq!(k.stick(0.3, true), None);
        assert_eq!(k.stick(0.9, true), Some(Output::Previous));
        assert_eq!(k.stick(1.0, true), None);
        assert_eq!(k.stick(0.4, true), None);
        assert_eq!(k.stick(0.1, true), None);
        assert_eq!(k.stick(-0.9, true), Some(Output::Next));
        assert_eq!(k.button(Button::RightTrigger, false), None);
        assert_eq!(k.stick(0.1, false), None);
        assert_eq!(k.stick(0.9, false), None);
        assert_eq!(k.stick(0.9, true), Some(Output::Previous));
    }
}
