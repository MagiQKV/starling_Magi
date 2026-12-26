use super::*;
use crate::prelude::*;
use crate::text::{TextContent, TextStyle};
use crate::{DrawContext, GuiClipRefusal, Host, Identifier, TextFormError};
use std::cell::Cell;

/// A client host with nothing but the clock the widgets may read.
#[derive(Default)]
struct Fake {
    now: Cell<u64>,
}
impl Host for Fake {}
crate::impl_host_areas!(Fake);
impl ClientHost for Fake {}
crate::impl_client_host_areas!(Fake, except(client_input, effects));
impl ClientInputClientHost for Fake {
    fn millis(&self) -> u64 {
        self.now.get()
    }
}
impl EffectsClientHost for Fake {}

/// What the widgets drew and the colours they used.
#[derive(Default)]
struct Recorder {
    fills: Vec<([f32; 4], u32)>,
    slices: Vec<(String, [f32; 4])>,
    sprites: Vec<(String, [f32; 4])>,
    inscribed: Vec<(String, [f32; 4])>,
    whole: Vec<(String, [f32; 4], Option<u32>)>,
    regions: Vec<(String, [f32; 4], [f32; 4], Option<u32>)>,
    labels: Vec<(Text, [f32; 4], u32)>,
    texts: Vec<(Text, [f32; 2], u32)>,
    scissors: Vec<[f32; 4]>,
    wrap_calls: Cell<usize>,
}

impl Recorder {
    fn wraps(&self) -> usize {
        self.wrap_calls.get()
    }
}

/// The characters of `text` with the style each reaches a line with, descending into children.
fn styled_chars(text: &Text) -> Vec<(char, TextStyle)> {
    let mut out = Vec::new();
    let mut push = |text: &Text| {
        if let TextContent::Literal(literal) = &text.content {
            for c in literal.chars() {
                out.push((c, text.style.clone()));
            }
        }
    };
    push(text);
    for child in &text.children {
        out.extend(styled_chars(child));
    }
    out
}

fn chars_width(chars: &[(char, TextStyle)]) -> f32 {
    chars.len() as f32 * 5.0
}

fn styled_line(chars: &[(char, TextStyle)]) -> Text {
    let mut line: Option<Text> = None;
    let mut run = String::new();
    let mut run_style = TextStyle::default();
    for (c, style) in chars {
        if run.is_empty() {
            run_style = style.clone();
        } else if run_style != *style {
            let piece = Text::literal(std::mem::take(&mut run)).with_style(run_style);
            line = Some(match line {
                Some(line) => line.append(piece),
                None => piece,
            });
            run_style = style.clone();
        }
        run.push(*c);
    }
    if !run.is_empty() {
        let piece = Text::literal(run).with_style(run_style);
        line = Some(match line {
            Some(line) => line.append(piece),
            None => piece,
        });
    }
    line.unwrap_or_else(|| Text::literal(""))
}

impl DrawContext for Recorder {
    fn fill(&mut self, rect: [f32; 4], argb: u32) {
        self.fills.push((rect, argb));
    }
    fn gui_nine_slice(&mut self, sprite: &str, rect: [f32; 4], _: u32) {
        self.slices.push((sprite.to_owned(), rect));
    }
    fn sprite(&mut self, name: &str, _: [f32; 4], dst: [f32; 4], _: Option<u32>) -> bool {
        self.sprites.push((name.to_owned(), dst));
        true
    }
    fn sprite_inscribed(&mut self, name: &str, rect: [f32; 4]) -> bool {
        self.inscribed.push((name.to_owned(), rect));
        true
    }
    fn sprite_whole(&mut self, name: &str, dst: [f32; 4], tint: Option<u32>) -> bool {
        self.whole.push((name.to_owned(), dst, tint));
        true
    }
    fn sprite_region(
        &mut self,
        name: &str,
        src: [f32; 4],
        dst: [f32; 4],
        tint: Option<u32>,
    ) -> bool {
        self.regions.push((name.to_owned(), src, dst, tint));
        true
    }
    fn scrolling_text(
        &mut self,
        text: &Text,
        rect: [f32; 4],
        argb: u32,
    ) -> Result<(), TextFormError> {
        self.labels.push((text.clone(), rect, argb));
        Ok(())
    }
    fn text_with_font(
        &mut self,
        _font: &Identifier,
        text: &Text,
        at: [f32; 2],
        argb: u32,
        _shadow: bool,
    ) -> Result<f32, TextFormError> {
        self.texts.push((text.clone(), at, argb));
        Ok(self.text_width_styled(text))
    }
    fn text_width(&self, text: &str) -> f32 {
        text.chars().count() as f32 * 5.0
    }
    fn text_width_styled(&self, text: &Text) -> f32 {
        chars_width(&styled_chars(text))
    }
    /// A real greedy word wrap over styled characters: the same break points and kept styles a
    /// font-driven split makes, so the label tests exercise the layout instead of a mock.
    fn wrap_text(&self, text: &Text, width: f32) -> Result<Vec<Text>, TextFormError> {
        self.wrap_calls.set(self.wrap_calls.get() + 1);
        let chars = styled_chars(text);
        let max = (width / 5.0).floor() as usize;
        if chars.is_empty() {
            return Ok(Vec::new());
        }
        let mut lines = Vec::new();
        let mut line: Vec<(char, TextStyle)> = Vec::new();
        let mut word: Vec<(char, TextStyle)> = Vec::new();
        for (c, style) in chars {
            if c == '\n' {
                line.append(&mut word);
                lines.push(styled_line(&line));
                line.clear();
                continue;
            }
            if c == ' ' {
                if !line.is_empty() && line.len() + word.len() > max {
                    while line.last().is_some_and(|(c, _)| *c == ' ') {
                        line.pop();
                    }
                    lines.push(styled_line(&line));
                    line.clear();
                }
                line.append(&mut word);
                line.push((c, style));
            } else {
                word.push((c, style));
                if line.is_empty() && word.len() > max {
                    lines.push(styled_line(&word));
                    word.clear();
                }
            }
        }
        if !line.is_empty() && line.len() + word.len() > max && !word.is_empty() {
            while line.last().is_some_and(|(c, _)| *c == ' ') {
                line.pop();
            }
            lines.push(styled_line(&line));
            line.clear();
        }
        line.append(&mut word);
        while line.last().is_some_and(|(c, _)| *c == ' ') {
            line.pop();
        }
        if !line.is_empty() {
            lines.push(styled_line(&line));
        }
        Ok(lines)
    }
    fn ellipsize(&self, text: &Text, width: f32) -> Result<Text, TextFormError> {
        let chars = styled_chars(text);
        if chars_width(&chars) <= width {
            return Ok(text.clone());
        }
        let ellipsis = Text::literal("...").with_style(text.style.clone());
        let room = (width - self.text_width_styled(&ellipsis)).max(0.0) / 5.0;
        let mut head = chars;
        head.truncate(room.floor() as usize);
        Ok(styled_line(&head).append(ellipsis))
    }
    fn with_scissor(
        &mut self,
        rect: [f32; 4],
        draw: &mut dyn FnMut(&mut dyn DrawContext),
    ) -> Result<(), GuiClipRefusal> {
        self.scissors.push(rect);
        draw(self);
        Ok(())
    }
}

#[test]
fn a_checkbox_toggles_from_a_click_and_a_key_and_draws_its_state() {
    let mut host = Fake::default();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    let mut boxed = Checkbox::new([0.0, 0.0, 100.0, 17.0], Text::literal("Erase"), false)
        .on_change(move |checked, _| log.lock().unwrap().push(checked));
    assert!(!boxed.checked());
    assert!(boxed.mouse_clicked(&mut host, [50.0, 8.0], 0, 0, false));
    assert!(boxed.checked());
    assert!(!boxed.mouse_clicked(&mut host, [500.0, 8.0], 0, 0, false));
    assert!(boxed.key_pressed(&mut host, "key.keyboard.space", false, 0));
    assert!(!boxed.checked());
    assert!(boxed.key_pressed(&mut host, "key.keyboard.keypad.enter", false, 0));
    assert!(boxed.checked());
    assert!(!boxed.key_pressed(&mut host, "key.keyboard.tab", false, 0));
    assert_eq!(*seen.lock().unwrap(), [true, false, true]);
    // `set_checked` edits silently.
    assert!(boxed.set_checked(false));
    assert!(!boxed.set_checked(false));
    assert_eq!(*seen.lock().unwrap(), [true, false, true]);

    let host = Fake::default();
    let mut record = Recorder::default();
    boxed.render(&host, &mut record, [0.0; 2], false, true, 0.0);
    assert_eq!(record.sprites[0].0, "widget/checkbox_highlighted");
    assert_eq!(record.sprites[0].1, [0.0, 0.0, 17.0, 17.0]);
    assert_eq!(record.texts[0].2, 0xFFE0_E0E0, "ARGB label colour kept");
    assert_eq!(record.texts[0].1, [21.0, 0.0]);

    assert_eq!(
        boxed.narration([0.0; 2]),
        Some(WidgetNarration::Checkbox {
            message: Text::literal("Erase"),
            selected: false,
            active: true,
        })
    );
}

#[test]
fn a_cycle_button_steps_wraps_reverses_and_wheel_scrolls() {
    let mut host = Fake::default();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    let mut cycle = CycleButton::new(
        [0.0, 0.0, 100.0, 20.0],
        vec![
            Text::literal("Low"),
            Text::literal("Medium"),
            Text::literal("High"),
        ],
    )
    .on_change(move |index, _| log.lock().unwrap().push(index));
    assert_eq!(cycle.value(), Some(&Text::literal("Low")));
    assert!(cycle.mouse_clicked(&mut host, [50.0, 10.0], 0, 0, false));
    assert_eq!(cycle.index(), 1);
    // Shift reverses the step (`onPress` with Shift).
    assert!(cycle.mouse_clicked(&mut host, [50.0, 10.0], 0, 1, false));
    assert_eq!(cycle.index(), 0);
    assert!(cycle.key_pressed(&mut host, "key.keyboard.keypad.enter", false, 0));
    assert_eq!(cycle.index(), 1);
    assert!(cycle.mouse_clicked(&mut host, [50.0, 10.0], 0, 0, false));
    assert_eq!(cycle.index(), 2);
    // The wheel advances and reverses, and stays put for a horizontal-only notch.
    assert!(cycle.mouse_scrolled(&mut host, [50.0, 10.0], [0.0, 1.0], 0));
    assert_eq!(cycle.index(), 0, "the last value wraps to the first");
    assert!(cycle.mouse_scrolled(&mut host, [50.0, 10.0], [0.0, -1.0], 0));
    assert_eq!(cycle.index(), 2);
    assert!(!cycle.mouse_scrolled(&mut host, [50.0, 10.0], [1.0, 0.0], 0));
    assert_eq!(*seen.lock().unwrap(), [1, 0, 1, 2, 0, 2]);
    assert!(!cycle.set_index(9), "an out-of-range index is ignored");
    assert!(cycle.set_index(1));
    assert!(!cycle.mouse_clicked(&mut host, [500.0, 10.0], 0, 0, false));

    let host = Fake::default();
    let mut record = Recorder::default();
    cycle.render(&host, &mut record, [0.0; 2], false, false, 0.0);
    assert_eq!(record.slices[0].0, "widget/button");
    assert_eq!(record.labels[0].0, Text::literal("Medium"));

    assert_eq!(
        cycle.narration([0.0; 2]),
        Some(WidgetNarration::Cycle {
            message: Text::literal("Medium"),
            next: Text::literal("High"),
            active: true,
        })
    );
}

fn rows(count: usize) -> Vec<Text> {
    (0..count)
        .map(|index| Text::literal(format!("Row {index}")))
        .collect()
}

#[test]
fn a_selection_list_selects_rows_hits_only_the_viewport_and_keys() {
    let mut host = Fake::default();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    let activated = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let activate_log = activated.clone();
    let mut list = SelectionList::new([0.0, 0.0, 100.0, 60.0], rows(10), 20.0)
        .on_select(move |index, _| log.lock().unwrap().push(index))
        .on_activate(move |index, _| activate_log.lock().unwrap().push(index));
    assert_eq!(list.max_scroll(), 140.0);
    assert!(list.mouse_clicked(&mut host, [10.0, 25.0], 0, 0, false));
    assert_eq!(list.selected(), Some(1));
    // A click outside the list is not a row hit.
    assert!(!list.mouse_clicked(&mut host, [150.0, 25.0], 0, 0, false));
    // A click in the scrollbar column is tracked, not a row hit.
    assert!(list.mouse_clicked(&mut host, [97.0, 5.0], 0, 0, false));
    assert_eq!(list.selected(), Some(1));
    assert_eq!(*seen.lock().unwrap(), [1]);

    // A real press, drag and release through the shared scroll core.
    assert!(list.mouse_dragged(&mut host, [97.0, 25.0], 0, [0.0, 20.0], 0));
    assert!(list.scroll() > 90.0);
    assert!(list.mouse_released(&mut host, [97.0, 25.0], 0, 0));
    assert!(!list.mouse_dragged(&mut host, [97.0, 25.0], 0, [0.0, 1.0], 0));
    list.set_scroll(0.0);

    // Half a row per wheel notch (`mouseScrolled`), clamped to the content.
    assert!(list.mouse_scrolled(&mut host, [50.0, 50.0], [0.0, -3.0], 0));
    assert_eq!(list.scroll(), 30.0);
    assert!(!list.mouse_scrolled(&mut host, [50.0, 50.0], [1.0, 0.0], 0));
    assert!(list.key_pressed(&mut host, "key.keyboard.end", false, 0));
    assert_eq!(list.selected(), Some(9));
    assert_eq!(list.scroll(), 140.0);
    assert!(list.key_pressed(&mut host, "key.keyboard.home", false, 0));
    assert_eq!(list.selected(), Some(0));
    assert_eq!(list.scroll(), 0.0);
    // At either end the arrow is not consumed, so focus can leave the list.
    assert!(!list.key_pressed(&mut host, "key.keyboard.up", false, 0));
    assert!(list.key_pressed(&mut host, "key.keyboard.down", false, 0));
    assert!(list.key_pressed(&mut host, "key.keyboard.enter", false, 0));
    assert_eq!(*activated.lock().unwrap(), [1]);
    assert_eq!(*seen.lock().unwrap(), [1, 9, 0, 1]);

    let host = Fake::default();
    let mut record = Recorder::default();
    list.render(&host, &mut record, [0.0; 2], false, true, 0.0);
    assert_eq!(record.scissors, [[0.0, 0.0, 94.0, 60.0]]);
    assert_eq!(record.labels.len(), 3, "the fourth row is clipped");
    // Two-rectangle vanilla selection art, not a full-width fill.
    assert_eq!(record.fills[0], ([1.0, 18.0, 92.0, 24.0], 0xFF00_0000));
    assert_eq!(record.fills[1], ([2.0, 19.0, 90.0, 22.0], 0xFFFF_FFFF));

    // Narration names the selected and hovered rows.
    let narration = list.narration([10.0, 25.0]).unwrap();
    let WidgetNarration::List {
        total,
        hovered,
        selected,
    } = narration
    else {
        panic!("a list narrates as a list");
    };
    assert_eq!(total, 10);
    assert_eq!(hovered, Some((1, Text::literal("Row 1"))));
    assert_eq!(selected, Some((1, Text::literal("Row 1"))));
}

#[test]
fn a_lost_focus_ends_a_scrollbar_drag() {
    let mut host = Fake::default();
    let mut list = SelectionList::new([0.0, 0.0, 100.0, 60.0], rows(10), 20.0);
    assert!(list.mouse_clicked(&mut host, [97.0, 5.0], 0, 0, false));
    assert!(list.mouse_dragged(&mut host, [97.0, 25.0], 0, [0.0, 20.0], 0));
    list.set_focused(false);
    assert!(!list.mouse_dragged(&mut host, [97.0, 45.0], 0, [0.0, 20.0], 0));
    // A fresh press starts a new drag with a new offset, not the old one.
    list.set_scroll(0.0);
    assert!(list.mouse_clicked(&mut host, [97.0, 5.0], 0, 0, false));
    assert!(list.mouse_dragged(&mut host, [97.0, 5.0], 0, [0.0, 0.0], 0));
    assert_eq!(list.scroll(), 0.0);
}

#[test]
fn a_tiny_row_height_cannot_overflow_the_keyboard_step() {
    let mut host = Fake::default();
    let mut list = SelectionList::new([0.0, 0.0, 80.0, 60.0], rows(2), f32::MIN_POSITIVE);
    assert!(list.select(1));
    // `viewport / row_height` saturates to `usize::MAX`; the step is bounded before it is added.
    assert!(list.key_pressed(&mut host, "key.keyboard.page.down", false, 0));
    assert_eq!(list.selected(), Some(1));
    assert!(list.key_pressed(&mut host, "key.keyboard.page.up", false, 0));
    assert_eq!(list.selected(), Some(0));
    assert!(!list.key_pressed(&mut host, "key.keyboard.up", false, 0));
}

#[test]
fn entering_focus_selects_the_first_row() {
    let mut list = SelectionList::new([0.0, 0.0, 100.0, 60.0], rows(3), 20.0);
    assert_eq!(list.selected(), None);
    list.set_focused(true);
    assert_eq!(list.selected(), Some(0));
}

#[test]
fn an_image_widget_draws_its_sprite_form_and_a_raw_texture_region() {
    let host = Fake::default();
    let mut record = Recorder::default();
    let mut image = ImageWidget::new([4.0, 6.0, 32.0, 32.0], "mymod:icons/star");
    assert!(!image.active());
    assert_eq!(image.region(), None);
    image.render(&host, &mut record, [0.0; 2], false, false, 0.0);
    // The sprite form is `blitSprite`: metadata-aware at the widget's own dimensions.
    assert_eq!(
        record.whole,
        [("mymod:icons/star".to_owned(), [4.0, 6.0, 32.0, 32.0], None)]
    );

    let mut texture = ImageWidget::texture(
        [1.0, 2.0, 40.0, 10.0],
        "mymod:art/panel",
        [8.0, 8.0, 16.0, 16.0],
    );
    assert_eq!(texture.region(), Some([8.0, 8.0, 16.0, 16.0]));
    texture.render(&host, &mut record, [0.0; 2], false, false, 0.0);
    assert_eq!(
        record.regions,
        [(
            "mymod:art/panel".to_owned(),
            [8.0, 8.0, 16.0, 16.0],
            [1.0, 2.0, 40.0, 10.0],
            None
        )]
    );

    let mut resizable =
        ResizableImageWidget::new([1.0, 2.0, 40.0, 10.0], "mymod:art/panel").tint(0x8033_66CC);
    assert_eq!(resizable.texture_region(), None);
    resizable.render(&host, &mut record, [0.0; 2], false, false, 0.0);
    assert_eq!(
        record.whole[1],
        (
            "mymod:art/panel".to_owned(),
            [1.0, 2.0, 40.0, 10.0],
            Some(0x8033_66CC)
        )
    );
    let mut region = ResizableImageWidget::new([1.0, 2.0, 40.0, 10.0], "mymod:art/panel")
        .region([0.0, 0.0, 8.0, 8.0])
        .tint(0x8033_66CC);
    region.render(&host, &mut record, [0.0; 2], false, false, 0.0);
    assert_eq!(
        record.regions[1],
        (
            "mymod:art/panel".to_owned(),
            [0.0, 0.0, 8.0, 8.0],
            [1.0, 2.0, 40.0, 10.0],
            Some(0x8033_66CC)
        )
    );
    region.clear_sprite();
    region.render(&host, &mut record, [0.0; 2], false, false, 0.0);
    assert_eq!(record.regions.len(), 2, "a cleared sprite draws nothing");
}

#[test]
fn a_sprite_icon_button_draws_nine_sliced_art_and_presses() {
    let mut host = Fake::default();
    let presses = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = presses.clone();
    let mut button = SpriteIconButton::new(
        [0.0, 0.0, 100.0, 20.0],
        "mymod:icons/gear",
        Text::literal("Options"),
        move |_| {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        },
    );
    assert!(button.mouse_clicked(&mut host, [10.0, 10.0], 0, 0, false));
    assert!(button.key_pressed(&mut host, "key.keyboard.keypad.enter", false, 0));
    assert!(button.key_pressed(&mut host, "key.keyboard.space", false, 0));
    assert_eq!(presses.load(std::sync::atomic::Ordering::Relaxed), 3);
    assert!(!button.mouse_clicked(&mut host, [500.0, 10.0], 0, 0, false));

    let mut host = Fake::default();
    let mut record = Recorder::default();
    button.render(&host, &mut record, [0.0; 2], false, true, 0.0);
    assert_eq!(record.slices[0].0, "widget/button_highlighted");
    // `TextAndIcon`: the icon is at the right edge, the label takes the rest.
    assert_eq!(record.inscribed[0].1, [82.0, 2.0, 16.0, 16.0]);
    assert_eq!(record.labels[0].1, [2.0, 0.0, 78.0, 20.0]);
    assert_eq!(
        button.narration([0.0; 2]),
        Some(WidgetNarration::Button {
            message: Text::literal("Options"),
            active: true,
        })
    );

    let mut centered = SpriteIconButton::icon_only([0.0, 0.0, 20.0, 20.0], "mymod:x", |_| {})
        .icon_size(12.0)
        .active(false);
    assert!(!centered.mouse_clicked(&mut host, [10.0, 10.0], 0, 0, false));
    centered.render(&host, &mut record, [0.0; 2], false, false, 0.0);
    assert_eq!(record.slices[1].0, "widget/button_disabled");
    assert_eq!(record.inscribed[1].1, [4.0, 4.0, 12.0, 12.0]);
}

#[test]
fn a_multi_line_label_wraps_left_aligned_ellipsizes_and_caches() {
    let host = Fake::default();
    let mut record = Recorder::default();
    let mut label = MultiLineTextWidget::new([0.0, 0.0, 35.0, 40.0], Text::literal("hello world"))
        .color(0xFF33_66CC);
    assert_eq!(
        label.lines(&record, 35.0).unwrap(),
        [Text::literal("hello"), Text::literal("world")]
    );
    label.render(&host, &mut record, [0.0; 2], false, false, 0.0);
    assert_eq!(record.texts.len(), 2);
    assert_eq!(record.texts[0].0, Text::literal("hello"));
    assert_eq!(record.texts[0].1, [0.0, 0.0], "left aligned by default");
    assert_eq!(record.texts[1].1, [0.0, 9.0]);
    assert_eq!(record.texts[0].2, 0xFF33_66CC, "ARGB colour forwarded");
    // A steady frame reuses the split: no second `wrap_text`.
    label.render(&host, &mut record, [0.0; 2], false, false, 0.0);
    assert_eq!(record.wraps(), 1, "the layout cache avoids re-splitting");

    // One row truncates the second line with a styled ellipsis.
    let mut short = MultiLineTextWidget::new([0.0, 0.0, 35.0, 9.0], Text::literal("hello world"));
    let mut record = Recorder::default();
    short.render(&host, &mut record, [0.0; 2], false, false, 0.0);
    assert_eq!(record.texts.len(), 1);
    let plain = format!("{:?}", record.texts[0].0);
    assert!(plain.contains("..."), "the cut line ends in an ellipsis");

    // Centring uses the measured line width, not the full rectangle.
    let mut centered =
        MultiLineTextWidget::new([0.0, 0.0, 100.0, 40.0], Text::literal("hi")).centered(true);
    let mut record = Recorder::default();
    centered.render(&host, &mut record, [0.0; 2], false, false, 0.0);
    assert_eq!(record.texts[0].1, [45.0, 0.0]);

    let mut single =
        StringWidget::new([0.0, 0.0, 100.0, 9.0], Text::literal("A title")).color(0xFFFF_0000);
    single.render(&host, &mut record, [0.0; 2], false, false, 0.0);
    let last = record.texts.last().unwrap();
    assert_eq!(last.1, [0.0, 0.0], "StringWidget is left aligned");
    assert_eq!(last.2, 0xFFFF_0000);
    let scrolling =
        StringWidget::new([0.0, 0.0, 20.0, 9.0], Text::literal("A long title")).scrolling(true);
    let mut record = Recorder::default();
    let mut scrolling = scrolling;
    scrolling.render(&host, &mut record, [0.0; 2], false, false, 0.0);
    assert_eq!(record.labels.len(), 1, "scrolling is opt-in");
}

#[test]
fn a_solid_colour_widget_fills_its_argb() {
    let host = Fake::default();
    let mut record = Recorder::default();
    let mut solid = SolidColorWidget::new([1.0, 2.0, 30.0, 40.0], 0x8033_66CC);
    assert!(!solid.active());
    assert_eq!(solid.argb(), 0x8033_66CC);
    solid.render(&host, &mut record, [0.0; 2], false, false, 0.0);
    assert_eq!(record.fills, [([1.0, 2.0, 30.0, 40.0], 0x8033_66CC)]);
}

#[test]
fn the_pure_data_widgets_cross_a_wire_boundary() {
    fn assert_wire<T: crate::wire::Wire>() {}
    assert_wire::<ImageWidget>();
    assert_wire::<ResizableImageWidget>();
    assert_wire::<SolidColorWidget>();
    assert_wire::<StringWidget>();
    assert_wire::<MultiLineTextWidget>();
}
