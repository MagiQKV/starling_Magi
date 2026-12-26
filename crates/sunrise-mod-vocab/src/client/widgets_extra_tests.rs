use super::*;
use crate::prelude::*;
use crate::{DrawContext, GuiClipRefusal, Host};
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

/// What the widgets drew and the clips they drew in.
#[derive(Default)]
struct Recorder {
    fills: Vec<([f32; 4], u32)>,
    sprites: Vec<(String, [f32; 4])>,
    labels: Vec<(Text, [f32; 4])>,
    slices: Vec<(String, [f32; 4])>,
    scissors: Vec<[f32; 4]>,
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
    fn scrolling_text(
        &mut self,
        text: &Text,
        rect: [f32; 4],
        _: u32,
    ) -> Result<(), crate::TextFormError> {
        self.labels.push((text.clone(), rect));
        Ok(())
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

/// #7385: `TextField::formatter` reaches the engine with the mounted field and maps each visible
/// run and its offset; the value it carries is untouched.
#[test]
fn a_text_field_carries_its_formatter_to_the_engine() {
    let field = TextField::new([0.0, 0.0, 100.0, 20.0], 32)
        .value("hunter2")
        .formatter(|run, at| Text::literal(format!("{at}:{}", "*".repeat(run.chars().count()))));
    assert!(format!("{field:?}").contains("has_formatter: true"));
    let parts = field.into_parts();
    assert_eq!(parts.value, "hunter2");
    let format = parts.formatter.expect("the formatter");
    assert_eq!(format("hunt", 0), Text::literal("0:****"));
    assert_eq!(format("er2", 4), Text::literal("4:***"));
    assert!(
        TextField::new([0.0, 0.0, 100.0, 20.0], 32)
            .into_parts()
            .formatter
            .is_none()
    );
}

#[test]
fn a_slider_snaps_clicks_and_arrow_keys_to_its_step() {
    let mut host = Fake::default();
    let mut slider = Slider::new(
        [0.0, 0.0, 100.0, 20.0],
        0.0,
        10.0,
        1.0,
        0.0,
        Text::literal("FOV"),
    );
    assert!(slider.mouse_clicked(&mut host, [54.0, 10.0], 0, 0, false));
    assert_eq!(slider.value(), 5.0);
    assert!(slider.key_pressed(&mut host, "key.keyboard.right", false, 0));
    assert_eq!(slider.value(), 6.0);
    assert!(slider.key_pressed(&mut host, "key.keyboard.end", false, 0));
    assert_eq!(slider.value(), 10.0);
    assert!(slider.key_pressed(&mut host, "key.keyboard.right", false, 0));
    assert_eq!(slider.value(), 10.0, "steps clamp at the maximum");
    assert!(slider.key_pressed(&mut host, "key.keyboard.home", false, 0));
    assert_eq!(slider.value(), 0.0);
}

#[test]
fn a_slider_drag_clamps_and_reports_each_change() {
    let mut host = Fake::default();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    let mut slider = Slider::new(
        [0.0, 0.0, 100.0, 20.0],
        0.0,
        10.0,
        1.0,
        0.0,
        Text::literal("FOV"),
    )
    .on_change(move |value, _| log.lock().unwrap().push(value));
    assert!(slider.mouse_clicked(&mut host, [50.0, 10.0], 0, 0, false));
    assert!(slider.mouse_dragged(&mut host, [500.0, 10.0], 0, [496.0, 0.0], 0));
    assert_eq!(slider.value(), 10.0);
    assert!(slider.mouse_released(&mut host, [500.0, 10.0], 0, 0));
    assert!(!slider.mouse_dragged(&mut host, [20.0, 10.0], 0, [0.0, 0.0], 0));
    assert_eq!(*seen.lock().unwrap(), [5.0, 10.0]);
}

#[test]
fn a_slider_snaps_to_multiples_of_the_step_magnitude() {
    // The nearest multiple of the step, not a grid anchored at the minimum.
    let mut offset = Slider::new(
        [0.0, 0.0, 100.0, 20.0],
        1.0,
        10.0,
        3.0,
        3.0,
        Text::literal("N"),
    );
    assert_eq!(offset.value(), 3.0);
    offset.set_value(4.0);
    assert_eq!(offset.value(), 3.0);
    offset.set_value(6.0);
    assert_eq!(offset.value(), 6.0);
    // A negative step snaps by its magnitude.
    let negative = Slider::new(
        [0.0, 0.0, 100.0, 20.0],
        0.0,
        10.0,
        -2.0,
        3.0,
        Text::literal("N"),
    );
    assert_eq!(negative.value(), 4.0);
    // Fractional steps snap the same way.
    let mut fractional = Slider::new(
        [0.0, 0.0, 100.0, 20.0],
        0.0,
        1.0,
        0.25,
        0.3,
        Text::literal("N"),
    );
    assert_eq!(fractional.value(), 0.25);
    fractional.set_value(0.4);
    assert_eq!(fractional.value(), 0.5);
}

#[test]
fn a_slider_edits_while_focused_and_keeps_a_cached_label() {
    let mut host = Fake::default();
    let mut slider = Slider::new(
        [0.0, 0.0, 100.0, 20.0],
        0.0,
        10.0,
        1.0,
        0.0,
        Text::literal("FOV"),
    )
    .label_format(|value| Text::literal(format!("{value} px")));
    assert_eq!(slider.message(), &Text::literal("0 px"));
    slider.set_focused(true);
    assert!(slider.key_pressed(&mut host, "key.keyboard.right", false, 0));
    assert_eq!(slider.value(), 1.0);
    assert_eq!(slider.message(), &Text::literal("1 px"));
    // Enter stops keyboard editing: the arrow key no longer changes the value.
    assert!(slider.key_pressed(&mut host, "key.keyboard.enter", false, 0));
    assert!(!slider.key_pressed(&mut host, "key.keyboard.right", false, 0));
    assert_eq!(slider.value(), 1.0);
}

#[test]
fn a_slider_draws_its_track_handle_and_label() {
    let host = Fake::default();
    let mut record = Recorder::default();
    let mut slider = Slider::new(
        [10.0, 10.0, 100.0, 20.0],
        0.0,
        10.0,
        1.0,
        5.0,
        Text::literal("FOV"),
    );
    slider.set_focused(true);
    slider.render(&host, &mut record, [0.0, 0.0], true, true, 0.0);
    assert_eq!(
        record.slices,
        [
            ("widget/slider".to_owned(), [10.0, 10.0, 100.0, 20.0]),
            (
                "widget/slider_handle_highlighted".to_owned(),
                [56.0, 10.0, 8.0, 20.0]
            ),
        ]
    );
    assert_eq!(record.labels.len(), 1);
    assert_eq!(
        record.labels[0].0,
        Text::translate(
            "options.generic_value",
            vec![Text::literal("FOV"), Text::literal("5")]
        )
    );
    assert_eq!(record.labels[0].1, [12.0, 10.0, 96.0, 20.0]);
}

#[test]
fn a_scroll_panel_clamps_the_wheel_and_keys_at_both_ends() {
    let mut host = Fake::default();
    let mut panel = ScrollPanel::new([0.0, 0.0, 100.0, 100.0], 500.0);
    assert_eq!(panel.max_scroll(), 400.0);
    assert!(panel.mouse_scrolled(&mut host, [50.0, 50.0], [0.0, -3.0], 0));
    assert_eq!(panel.scroll(), 60.0);
    assert!(panel.mouse_scrolled(&mut host, [50.0, 50.0], [0.0, -100.0], 0));
    assert_eq!(panel.scroll(), 400.0);
    assert!(panel.mouse_scrolled(&mut host, [50.0, 50.0], [0.0, 100.0], 0));
    assert_eq!(panel.scroll(), 0.0);
    assert!(panel.key_pressed(&mut host, "key.keyboard.end", false, 0));
    assert_eq!(panel.scroll(), 400.0);
    assert!(!panel.mouse_scrolled(&mut host, [500.0, 50.0], [0.0, -1.0], 0));
    // A horizontal-only notch is not a vertical scroll.
    assert!(!panel.mouse_scrolled(&mut host, [50.0, 50.0], [1.0, 0.0], 0));
}

#[test]
fn a_scroll_panel_thumb_drags_within_its_track() {
    let mut host = Fake::default();
    let mut panel = ScrollPanel::new([0.0, 0.0, 100.0, 100.0], 500.0);
    let thumb = panel.thumb().unwrap();
    assert!(panel.mouse_clicked(&mut host, [thumb[0] + 1.0, thumb[1] + 1.0], 0, 0, false));
    assert!(panel.mouse_dragged(&mut host, [thumb[0] + 1.0, 500.0], 0, [0.0, 500.0], 0));
    assert_eq!(panel.scroll(), 400.0);
    assert!(panel.mouse_released(&mut host, [thumb[0], 500.0], 0, 0));
    assert!(panel.thumb().is_some());
}

#[test]
fn a_short_scroll_panel_thumb_still_travels() {
    let mut host = Fake::default();
    let mut panel = ScrollPanel::new([0.0, 0.0, 100.0, 30.0], 500.0);
    let thumb = panel.thumb().unwrap();
    assert_eq!(
        thumb[3], 22.0,
        "a short thumb stretches to the track less its eight-pixel travel"
    );
    assert!(panel.mouse_clicked(&mut host, [thumb[0] + 1.0, thumb[1] + 1.0], 0, 0, false));
    assert!(panel.mouse_dragged(&mut host, [thumb[0] + 1.0, 500.0], 0, [0.0, 500.0], 0));
    assert_eq!(panel.scroll(), panel.max_scroll());
}

#[test]
fn a_scroll_panel_clips_and_offsets_its_content() {
    let host = Fake::default();
    let mut record = Recorder::default();
    let mut panel = ScrollPanel::new([10.0, 20.0, 100.0, 100.0], 500.0)
        .content(|draw, viewport| draw.fill(viewport, 0xFFFF_FFFF));
    panel.set_scroll(30.0);
    panel.render(&host, &mut record, [0.0, 0.0], false, false, 0.0);
    assert_eq!(record.scissors, [[10.0, 20.0, 94.0, 100.0]]);
    assert_eq!(record.fills[1], ([10.0, -10.0, 94.0, 500.0], 0xFFFF_FFFF));
    assert_eq!(record.fills[0], ([10.0, 20.0, 100.0, 100.0], 0x8000_0000));
}

/// #7365: `on_release` runs once, with the final value, when a mouse drag ends
/// (`AbstractSliderButton.onRelease`); `on_change` keeps running on every step, and a keyboard
/// edit or a release with no drag never calls `on_release`.
#[test]
fn a_slider_reports_the_final_value_once_when_a_drag_ends() {
    use std::sync::{Arc, Mutex};
    let mut host = Fake::default();
    let changes = Arc::new(Mutex::new(Vec::new()));
    let releases = Arc::new(Mutex::new(Vec::new()));
    let (c, r) = (changes.clone(), releases.clone());
    let mut slider = Slider::new(
        [0.0, 0.0, 108.0, 20.0],
        0.0,
        10.0,
        1.0,
        0.0,
        Text::literal("Distance"),
    )
    .on_change(move |value, _| c.lock().unwrap().push(value))
    .on_release(move |value, _| r.lock().unwrap().push(value));
    // The track runs from x 4 to 104: a click at 24 is 2, a drag to 54 is 5, then 84 is 8.
    assert!(slider.mouse_clicked(&mut host, [24.0, 10.0], 0, 0, false));
    assert!(slider.mouse_dragged(&mut host, [54.0, 10.0], 0, [30.0, 0.0], 0));
    assert!(slider.mouse_dragged(&mut host, [84.0, 10.0], 0, [30.0, 0.0], 0));
    assert!(
        releases.lock().unwrap().is_empty(),
        "nothing before the release"
    );
    assert!(slider.mouse_released(&mut host, [84.0, 10.0], 0, 0));
    assert_eq!(*changes.lock().unwrap(), [2.0, 5.0, 8.0]);
    assert_eq!(*releases.lock().unwrap(), [8.0]);
    // A second release with no drag, and a keyboard edit, leave it alone.
    assert!(!slider.mouse_released(&mut host, [84.0, 10.0], 0, 0));
    slider.set_focused(true);
    assert!(slider.key_pressed(&mut host, "key.keyboard.right", false, 0));
    assert_eq!(slider.value(), 9.0);
    assert_eq!(*releases.lock().unwrap(), [8.0]);
}
