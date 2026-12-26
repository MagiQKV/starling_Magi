use super::widget_test_support::{FakeHost, Recorder};
use super::*;
use crate::{DrawContext, GuiDrawError};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

#[test]
fn container_list_clips_clicks_forwards_slider_drag_and_offsets_render() {
    let mut host = FakeHost::default();
    let last_val = Arc::new(AtomicUsize::new(0));
    let mut entries = Vec::new();
    for i in 0..8 {
        let sink = Arc::clone(&last_val);
        let slider = Slider::new(
            [0.0, 2.0, 150.0, 20.0],
            0.0,
            100.0,
            1.0,
            10.0 * i as f64,
            Text::literal(format!("Row {i}")),
        )
        .tooltip(WidgetTooltip::new(Text::literal(format!("Tip {i}"))))
        .on_change(move |v, _| {
            sink.store(v.round() as usize, Ordering::Relaxed);
        });
        entries.push(ContainerListEntry::single(slider));
    }
    // Full list width 200, row_width 150 -> row_x = 10 + floor((200 - 150)/2) = 35 (vanilla getRowLeft).
    // The scrollbar column is the list's right edge, x = 10 + 200 - 6 = 204; the viewport is 194 wide.
    let mut list = ContainerObjectSelectionList::new([10.0, 20.0, 200.0, 100.0], 25.0)
        .row_width(150.0)
        .entries(entries);
    // 8 rows * 25 + 4 padding = 204 content height -> max_scroll = 104.
    assert_eq!(list.max_scroll(), 104.0);

    // Click outside the viewport (above y=20) is ignored.
    assert!(!list.mouse_clicked(&mut host, [80.0, 10.0], 0, 0, false));

    // Wheel step is row_height / 2 = 12.5 (vanilla AbstractSelectionList).
    assert!(list.mouse_scrolled(&mut host, [80.0, 50.0], [0.0, -2.0], 0));
    assert_eq!(list.scroll(), 25.0);
    list.set_scroll(0.0);

    // Click on scrollbar track starts drag without jumping (vanilla updateScrolling),
    // then dragging down moves scroll relatively.
    let track_x = 205.0;
    assert!(list.mouse_clicked(&mut host, [track_x, 30.0], 0, 0, false));
    assert_eq!(list.scroll(), 0.0);
    assert!(list.mouse_dragged(&mut host, [track_x, 80.0], 0, [0.0, 50.0], 0));
    // Track height = 100, thumb height = 100*100/204, grabbed at its top + 10, so the thumb top
    // moves 50 of its 100 - 100*100/204 travel: 50 / (100 - 10000/204) * 104 = 102.
    assert!((list.scroll() - 102.0).abs() < 0.01);
    assert!(list.mouse_released(&mut host, [track_x, 80.0], 0, 0));

    // Reset to top, scroll down by 25 px (one row), then click row 1's slider in the viewport.
    list.set_scroll(25.0);
    // Row 1 top = viewport_y(20) + header_padding(2) + 25 - scroll(25) = 22; slider y=[24..44].
    assert!(list.mouse_clicked(&mut host, [35.0 + 75.0, 32.0], 0, 0, false));
    assert_eq!(list.focused_child(), Some((1, 0)));
    assert_eq!(last_val.load(Ordering::Relaxed), 50);

    // Releasing a different button (right-click) must NOT drop the active left-button slider drag.
    assert!(!list.mouse_released(&mut host, [35.0 + 75.0, 32.0], 1, 0));

    // Dragging the slider with left button still updates it even past the right edge of the row.
    assert!(list.mouse_dragged(&mut host, [35.0 + 150.0, 32.0], 0, [75.0, 0.0], 0));
    assert_eq!(last_val.load(Ordering::Relaxed), 100);
    assert!(list.mouse_released(&mut host, [35.0 + 150.0, 32.0], 0, 0));

    // Rendering clips to viewport and translates visible rows into screen coordinates.
    let mut rec = Recorder::default();
    list.render(&host, &mut rec, [35.0 + 20.0, 32.0], true, true, 0.0);
    assert_eq!(rec.scissors[0], [10.0, 20.0, 194.0, 100.0]);
    assert!(
        rec.slices.iter().any(|(s, r)| s == "widget/slider"
            && (r[0] - 35.0).abs() < 0.01
            && (r[1] - 24.0).abs() < 0.01),
        "expected row 1 slider translated to (35, 24), got {:?}",
        rec.slices
    );
    // Scrollbar drawn in the right-edge column, full height 100.
    assert!(
        rec.slices
            .iter()
            .any(|(s, r)| s == "widget/scroller_background" && *r == [204.0, 20.0, 6.0, 100.0]),
        "expected scrollbar background at x=204, got {:?}",
        rec.slices
    );
    // Hovered child tooltip is forwarded.
    assert_eq!(
        ScreenWidget::tooltip(&list).map(|t| t.message),
        Some(Text::literal("Tip 1"))
    );
}

#[test]
fn container_list_tab_and_arrow_traversal_scrolls_and_exits_at_bounds() {
    let mut host = FakeHost::default();
    let mut entries = Vec::new();
    for i in 0..6 {
        let left = Slider::new(
            [0.0, 2.0, 70.0, 20.0],
            0.0,
            10.0,
            1.0,
            0.0,
            Text::literal(format!("L{i}")),
        );
        let right = Slider::new(
            [80.0, 2.0, 70.0, 20.0],
            0.0,
            10.0,
            1.0,
            0.0,
            Text::literal(format!("R{i}")),
        )
        .active(i != 1); // inactive child must be skipped
        entries.push(ContainerListEntry::pair(left, right));
    }
    // 6 rows * 25 + 4 padding = 154 content height; viewport height 60 -> max_scroll = 94.
    let mut list =
        ContainerObjectSelectionList::new([0.0, 0.0, 200.0, 60.0], 25.0).entries(entries);

    // Focus entering the list focuses (0, 0).
    list.set_focused(true);
    assert_eq!(list.focused_child(), Some((0, 0)));

    // A focused Slider edits with Up/Down, so Enter ends its keyboard editing first; then Up/Down
    // traverse rows. The slider entered gets its editing back with the focus.
    assert!(list.key_pressed(&mut host, "key.keyboard.enter", false, 0));
    assert!(list.key_pressed(&mut host, "key.keyboard.down", false, 0));
    assert_eq!(list.focused_child(), Some((1, 0)));
    assert!(list.key_pressed(&mut host, "key.keyboard.enter", false, 0));
    assert!(list.key_pressed(&mut host, "key.keyboard.up", false, 0));
    assert_eq!(list.focused_child(), Some((0, 0)));

    // Tab advances through active children, skipping inactive (1, 1).
    assert!(list.key_pressed(&mut host, "key.keyboard.tab", false, 0));
    assert_eq!(list.focused_child(), Some((0, 1)));
    assert!(list.key_pressed(&mut host, "key.keyboard.tab", false, 0));
    assert_eq!(list.focused_child(), Some((1, 0)));
    assert!(list.key_pressed(&mut host, "key.keyboard.tab", false, 0));
    assert_eq!(list.focused_child(), Some((2, 0)));

    // Stepping down to the bottom row scrolls it into view: row 5 spans [127..152],
    // viewport_h = 60 -> exact scroll = 152 - 60 = 92.
    for _ in 0..7 {
        assert!(list.key_pressed(&mut host, "key.keyboard.tab", false, 0));
    }
    assert_eq!(list.focused_child(), Some((5, 1)));
    assert_eq!(list.scroll(), 92.0);

    // One more Tab past the last child clears child focus and returns false so the screen takes over.
    assert!(!list.key_pressed(&mut host, "key.keyboard.tab", false, 0));
    assert_eq!(list.focused_child(), None);

    // Shift+Tab from cleared focus enters from the end.
    assert!(list.key_pressed(&mut host, "key.keyboard.tab", false, 1));
    assert_eq!(list.focused_child(), Some((5, 1)));
}

#[test]
fn container_list_offset_draw_context_refuses_raw_draw_gui() {
    struct GuiProbe(Arc<AtomicBool>);
    impl ScreenWidget for GuiProbe {
        fn bounds(&self) -> [f32; 4] {
            [0.0, 0.0, 100.0, 20.0]
        }
        fn render(
            &mut self,
            _: &dyn ClientHost,
            draw: &mut dyn DrawContext,
            _: [f32; 2],
            _: bool,
            _: bool,
            _: f32,
        ) {
            let res = draw.draw_gui(&mut |_| Ok(()));
            self.0.store(
                matches!(res, Err(GuiDrawError::Unavailable)),
                Ordering::Relaxed,
            );
        }
    }

    let host = FakeHost::default();
    let refused = Arc::new(AtomicBool::new(false));
    let mut list = ContainerObjectSelectionList::new([0.0, 0.0, 200.0, 60.0], 25.0).entries(vec![
        ContainerListEntry::single(GuiProbe(Arc::clone(&refused))),
    ]);
    let mut rec = Recorder::default();
    list.render(&host, &mut rec, [0.0, 0.0], false, false, 0.0);
    assert!(refused.load(Ordering::Relaxed));
}
