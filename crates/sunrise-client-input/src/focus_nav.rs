//! Vanilla-style 2D rectangle focus navigation geometry (`ScreenRectangle` /
//! `ContainerEventHandler.nextFocusPathInDirection`, 26.3), scroll-area
//! stepping, resize refinding, and slider track math.
//!
//! Neutral engine geometry shared by keyboard focus navigation (`key_focus`,
//! `menu_focus`, `startup_menu`), widgets (`widgets::ScrollArea`), and any
//! input device that walks focus targets.

/// A rectangle `[x, y, w, h]` in GUI pixels.
pub type Rect = [f32; 4];

/// A cardinal focus navigation direction (`ScreenDirection`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FocusDir {
    Up,
    Down,
    Left,
    Right,
}

impl FocusDir {
    /// The direction as `(axis: 0 = x, 1 = y; positive)`.
    pub fn axis_positive(self) -> (usize, bool) {
        match self {
            Self::Up => (1, false),
            Self::Down => (1, true),
            Self::Left => (0, false),
            Self::Right => (0, true),
        }
    }

    pub fn is_horizontal(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }

    pub fn is_vertical(self) -> bool {
        matches!(self, Self::Up | Self::Down)
    }
}

/// A list drawn with a scrollbar (`ui::scrollbar`), how far it is scrolled (a list
/// moving a whole row a notch draws the same rectangles, so they can't tell) and
/// the ways it can still scroll.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollArea {
    pub rect: Rect,
    pub amount: f32,
    pub max: f32,
    pub up: bool,
    pub down: bool,
}

impl ScrollArea {
    /// A row counts while any of it is in view: the stick can leave the focus on one nearly gone.
    pub fn holds(&self, r: &Rect) -> bool {
        let x = r[0] + r[2] / 2.0;
        let [ax, ay, aw, ah] = self.rect;
        (ax..ax + aw).contains(&x) && r[1] < ay + ah && r[1] + r[3] > ay
    }
    /// All of a row is in view.
    pub fn shows(&self, r: &Rect) -> bool {
        let [_, ay, _, ah] = self.rect;
        self.holds(r) && r[1] + 0.5 >= ay && r[1] + r[3] <= ay + ah + 0.5
    }
}

/// A vertical focus step, with lists: the strict step, unless it would land
/// outside the view of the list `from` is in, or only partly in it, while that
/// list can still scroll that way, when there is none (`None`) and the list
/// scrolls instead: its hidden rows come first and whole, as vanilla's arrow
/// keys walk a selection list's entries (`ensureVisible`).
pub fn list_step(
    from: Rect,
    dir: FocusDir,
    targets: &[Rect],
    areas: &[ScrollArea],
) -> Option<usize> {
    let step = focus_step_strict(from, dir, targets)?;
    let can_scroll = |a: &ScrollArea| {
        if dir == FocusDir::Up { a.up } else { a.down }
    };
    let leaves = areas
        .iter()
        .find(|a| a.holds(&from))
        .is_some_and(|a| can_scroll(a) && !a.shows(&targets[step]));
    (!leaves).then_some(step)
}

/// Arrow-key focus navigation as vanilla does it
/// (`ContainerEventHandler.nextFocusPathInDirection`), over every target of
/// the screen at once: from a strip one pixel past the focused edge, the
/// nearest target overlapping it on the other axis wins (ties: leftmost or
/// topmost); without one, the target whose facing edge's centre is nearest
/// the focused edge's centre (`nextFocusPathVaguelyInDirection`). Bounds are
/// inclusive as in `ScreenRectangle` (a right edge is `x + w - 1`).
pub fn focus_step_rect(from: Rect, dir: FocusDir, targets: &[Rect]) -> Option<usize> {
    focus_step_strict(from, dir, targets).or_else(|| focus_step_vague(from, dir, targets))
}

/// The first pass of [`focus_step_rect`]: targets overlapping the focused
/// one on the other axis (a row, a column).
pub fn focus_step_strict(from: Rect, dir: FocusDir, targets: &[Rect]) -> Option<usize> {
    let (axis, positive) = dir.axis_positive();
    let other = 1 - axis;
    let lo = |r: &Rect, a: usize| r[a];
    let hi = |r: &Rect, a: usize| r[a] + r[a + 2] - 1.0;
    // Bound in a direction (`getBoundInDirection`).
    let bound = |r: &Rect, a: usize, pos: bool| if pos { hi(r, a) } else { lo(r, a) };
    let after = |a: f32, b: f32| if positive { a > b + 1e-3 } else { b > a + 1e-3 };
    // `getBorder(direction)`: the strip one pixel past the focused edge.
    let mut strip = from;
    strip[axis] = bound(&from, axis, positive) + if positive { 1.0 } else { -1.0 };
    strip[axis + 2] = 1.0;
    let first = bound(&strip, axis, !positive);
    let same = |a: &Rect, b: &Rect| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.5);
    let mut strict: Vec<(usize, f32, f32)> = targets
        .iter()
        .enumerate()
        .filter(|(_, r)| !same(r, &from))
        .filter(|(_, r)| lo(r, other).max(lo(&strip, other)) <= hi(r, other).min(hi(&strip, other)))
        .filter(|(_, r)| {
            let child_first = bound(r, axis, !positive);
            after(child_first, first)
                || ((child_first - first).abs() < 1e-3
                    && after(bound(r, axis, positive), bound(&strip, axis, positive)))
        })
        .map(|(i, r)| (i, bound(r, axis, !positive), lo(r, other)))
        .collect();
    strict.sort_by(|a, b| {
        let primary = if positive {
            a.1.total_cmp(&b.1)
        } else {
            b.1.total_cmp(&a.1)
        };
        primary.then(a.2.total_cmp(&b.2))
    });
    strict.first().map(|s| s.0)
}

/// The second pass of [`focus_step_rect`]: the target whose facing edge's
/// centre is nearest the focused edge's centre.
pub fn focus_step_vague(from: Rect, dir: FocusDir, targets: &[Rect]) -> Option<usize> {
    let (axis, positive) = dir.axis_positive();
    let other = 1 - axis;
    let lo = |r: &Rect, a: usize| r[a];
    let hi = |r: &Rect, a: usize| r[a] + r[a + 2] - 1.0;
    let bound = |r: &Rect, a: usize, pos: bool| if pos { hi(r, a) } else { lo(r, a) };
    let after = |a: f32, b: f32| if positive { a > b + 1e-3 } else { b > a + 1e-3 };
    let same = |a: &Rect, b: &Rect| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.5);
    let mut strip = from;
    strip[axis] = bound(&from, axis, positive) + if positive { 1.0 } else { -1.0 };
    strip[axis + 2] = 1.0;
    let centre = |r: &Rect, a: usize| (hi(r, a) + lo(r, a)) / 2.0;
    let edge = bound(&strip, axis, positive);
    let mid = centre(&strip, other);
    targets
        .iter()
        .enumerate()
        .filter(|(_, r)| !same(r, &from))
        .filter_map(|(i, r)| {
            let facing = bound(r, axis, !positive);
            after(facing, edge).then(|| {
                let (d1, d2) = (facing - edge, centre(r, other) - mid);
                (i, d1 * d1 + d2 * d2)
            })
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// How far a list scrolled between two frames' targets: the vertical shift
/// most targets of the same position and size agree on (targets that didn't
/// move, outside the list, don't count), for a list scrolled towards its end
/// (`down`: the rows moved up) or its start. `None` when nothing moved that way.
/// It takes the direction because half a row's scroll votes the same both ways.
pub fn scroll_shift(before: &[Rect], after: &[Rect], down: bool) -> Option<f32> {
    let same = |a: &Rect, b: &Rect| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.5);
    if before.len() == after.len() && before.iter().zip(after).all(|(a, b)| same(a, b)) {
        return None;
    }
    // Most votes; among equals the smallest move (the next row, not a far one).
    shift_votes(before, after)
        .into_iter()
        .filter(|v| (v.0 < 0.0) == down)
        .max_by(|a, b| a.1.cmp(&b.1).then(b.0.abs().total_cmp(&a.0.abs())))
        .map(|v| v.0)
}

/// Every vertical shift that would carry a `before` target onto an `after`
/// target of the same position and size, with how many it would.
fn shift_votes(before: &[Rect], after: &[Rect]) -> Vec<(f32, usize)> {
    let mut votes: Vec<(f32, usize)> = Vec::new();
    for b in before {
        for a in after {
            let dy = a[1] - b[1];
            if (a[0] - b[0]).abs() < 0.5
                && (a[2] - b[2]).abs() < 0.5
                && (a[3] - b[3]).abs() < 0.5
                && dy.abs() >= 0.5
            {
                match votes.iter_mut().find(|v| (v.0 - dy).abs() < 0.5) {
                    Some(v) => v.1 += 1,
                    None => votes.push((dy, 1)),
                }
            }
        }
    }
    votes
}

/// Pick a point inside `area` not covered by any rectangle in `covered` so a
/// delivered mouse-wheel event scrolls the area instead of cycling a widget
/// (`CycleButton.mouseScrolled`) or scrolling an inner multiline field.
/// Prefers the right gutter / scrollbar strip and margins before scanning the
/// interior; falls back to the centre if every sampled point is covered.
pub fn scroll_point(area: Rect, covered: &[Rect]) -> (f32, f32) {
    let [ax, ay, aw, ah] = area;
    let cx = ax + aw / 2.0;
    let cy = ay + ah / 2.0;
    let inside_any = |px: f32, py: f32| {
        covered
            .iter()
            .any(|&[x, y, w, h]| px >= x && px < x + w && py >= y && py < y + h)
    };
    let clamp = |px: f32, py: f32| {
        (
            px.clamp(ax, (ax + aw - 1.0).max(ax)),
            py.clamp(ay, (ay + ah - 1.0).max(ay)),
        )
    };
    let candidates = [
        (ax + aw - 3.0, cy),
        (ax + aw - 3.0, ay + 4.0),
        (ax + aw - 3.0, ay + ah - 4.0),
        (ax + 2.0, cy),
        (ax + 2.0, ay + 4.0),
        (cx, ay + 1.0),
        (cx, ay + ah - 2.0),
        (cx, cy),
    ];
    for (px, py) in candidates {
        let (px, py) = clamp(px, py);
        if !inside_any(px, py) {
            return (px, py);
        }
    }
    for row in 1..6 {
        let py = ay + ah * (row as f32 / 6.0);
        for col in 1..6 {
            let px = ax + aw * (col as f32 / 6.0);
            let (px, py) = clamp(px, py);
            if !inside_any(px, py) {
                return (px, py);
            }
        }
    }
    (cx, cy)
}

/// The target a focus rectangle stands for once the screen's size changed:
/// the same widget, by its place in the draw order when the screen drew as
/// many; else the target nearest where its centre falls at the new size.
pub fn refind_resized(
    focus: Rect,
    before: &[Rect],
    after: &[Rect],
    old: (f32, f32),
    new: (f32, f32),
) -> Option<usize> {
    let same = |r: &Rect| r.iter().zip(&focus).all(|(a, b)| (a - b).abs() < 0.5);
    if before.len() == after.len()
        && let Some(i) = before.iter().position(same)
    {
        return Some(i);
    }
    let at = rescaled(
        (focus[0] + focus[2] / 2.0, focus[1] + focus[3] / 2.0),
        old,
        new,
    );
    let centres: Vec<(f32, f32)> = after
        .iter()
        .map(|r| (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0))
        .collect();
    nearest(at, &centres, f32::INFINITY)
}

/// A point at the same place, proportionally, on a screen of another size.
pub fn rescaled(at: (f32, f32), old: (f32, f32), new: (f32, f32)) -> (f32, f32) {
    (at.0 * new.0 / old.0.max(1.0), at.1 * new.1 / old.1.max(1.0))
}

/// The target a remembered focus rectangle stands for in a new frame: the
/// same rectangle, else the nearest centre within `radius` (the screen
/// moved it a little: a scrolled list, a resized window).
pub fn refind(focus: Rect, targets: &[Rect], radius: f32) -> Option<usize> {
    let same = |r: &Rect| r.iter().zip(&focus).all(|(a, b)| (a - b).abs() < 0.5);
    if let Some(i) = targets.iter().position(same) {
        return Some(i);
    }
    let c = |r: &Rect| (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
    let centres: Vec<(f32, f32)> = targets.iter().map(c).collect();
    nearest(c(&focus), &centres, radius)
}

/// A slider nudge: the pointer x that sets `value` (0..1) on a track
/// `[start, width]` (for vanilla's sliders `x + 4` and `w - 8`:
/// `AbstractSliderButton.setValueFromMouse` inverted).
pub fn slider_x(track: [f32; 2], value: f32) -> f32 {
    track[0] + value.clamp(0.0, 1.0) * track[1]
}

/// The target within `radius` of `at`, nearest first (the cursor settles
/// onto a slot or button when the stick lets go).
pub fn nearest(at: (f32, f32), targets: &[(f32, f32)], radius: f32) -> Option<usize> {
    targets
        .iter()
        .enumerate()
        .map(|(i, t)| (i, (t.0 - at.0).hypot(t.1 - at.1)))
        .filter(|(_, d)| *d <= radius)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_follows_vanilla_arrow_navigation() {
        // An options screen: two columns of 150-wide buttons 20 high with
        // 4 pixels between rows, a full-width Done button under them.
        let mut rects: Vec<Rect> = (0..6)
            .map(|i| {
                let (col, row) = (i % 2, i / 2);
                [
                    5.0 + col as f32 * 160.0,
                    40.0 + row as f32 * 24.0,
                    150.0,
                    20.0,
                ]
            })
            .collect();
        rects.push([85.0, 120.0, 150.0, 20.0]);
        assert_eq!(focus_step_rect(rects[0], FocusDir::Right, &rects), Some(1));
        assert_eq!(focus_step_rect(rects[1], FocusDir::Right, &rects), None);
        assert_eq!(focus_step_rect(rects[0], FocusDir::Down, &rects), Some(2));
        assert_eq!(focus_step_rect(rects[3], FocusDir::Up, &rects), Some(1));
        assert_eq!(focus_step_rect(rects[0], FocusDir::Up, &rects), None);
        // Done overlaps both columns: down from either bottom button lands
        // on it, up from it picks the leftmost overlapping one.
        assert_eq!(focus_step_rect(rects[5], FocusDir::Down, &rects), Some(6));
        assert_eq!(focus_step_rect(rects[4], FocusDir::Down, &rects), Some(6));
        assert_eq!(focus_step_rect(rects[6], FocusDir::Up, &rects), Some(4));
        // Nothing overlaps on the other axis: the vague pass takes the
        // nearest facing edge (a crafting result right of the grid).
        let grid: Vec<Rect> = vec![
            [10.0, 10.0, 16.0, 16.0],
            [28.0, 10.0, 16.0, 16.0],
            [10.0, 28.0, 16.0, 16.0],
            [28.0, 28.0, 16.0, 16.0],
            [80.0, 50.0, 16.0, 16.0],
        ];
        assert_eq!(focus_step_rect(grid[1], FocusDir::Right, &grid), Some(4));
        assert_eq!(focus_step_rect(grid[4], FocusDir::Left, &grid), Some(3));
        assert_eq!(focus_step_rect(grid[0], FocusDir::Down, &grid), Some(2));
        // The focused rectangle itself is never a step, even listed twice.
        let dup = vec![grid[0], grid[0]];
        assert_eq!(focus_step_rect(grid[0], FocusDir::Right, &dup), None);
    }

    #[test]
    fn scroll_point_avoids_covered_widgets_inside_scroll_area() {
        let area = [10.0, 40.0, 200.0, 120.0];
        let cycle_row = [10.0, 60.0, 192.0, 80.0];
        let (x, y) = scroll_point(area, &[cycle_row]);
        assert!(x >= area[0] && x < area[0] + area[2]);
        assert!(y >= area[1] && y < area[1] + area[3]);
        assert!(
            !(x >= cycle_row[0]
                && x < cycle_row[0] + cycle_row[2]
                && y >= cycle_row[1]
                && y < cycle_row[1] + cycle_row[3]),
            "scroll_point ({x}, {y}) must avoid covered cycle widget"
        );
    }

    #[test]
    fn a_list_step_scrolls_rather_than_leave_a_list_that_can() {
        let rows = |n: usize| -> Vec<Rect> {
            (0..n)
                .map(|i| [100.0, 40.0 + i as f32 * 36.0, 270.0, 36.0])
                .collect()
        };
        let back: Rect = [150.0, 220.0, 150.0, 20.0];
        let search: Rect = [150.0, 10.0, 150.0, 20.0];
        let mut targets = rows(4);
        targets.extend([back, search]);
        let area = |up, down| ScrollArea {
            rect: [0.0, 40.0, 380.0, 144.0],
            amount: 0.0,
            max: 100.0,
            up,
            down,
        };
        let (down, up) = (FocusDir::Down, FocusDir::Up);
        let step = |from, button, area: &[ScrollArea]| list_step(from, button, &targets, area);
        // A row below in view comes first.
        assert_eq!(step(targets[1], down, &[area(true, true)]), Some(2));
        // The last row in view: more below scrolls; none leaves.
        assert_eq!(step(targets[3], down, &[area(true, true)]), None);
        assert_eq!(step(targets[3], down, &[area(true, false)]), Some(4));
        // The first row in view, the same upwards.
        assert_eq!(step(targets[0], up, &[area(true, false)]), None);
        assert_eq!(step(targets[0], up, &[area(false, true)]), Some(5));
        // From outside the list it enters it, and no list means a plain step.
        assert_eq!(step(back, up, &[area(true, true)]), Some(3));
        assert_eq!(step(targets[3], down, &[]), Some(4));
    }

    #[test]
    fn a_list_step_shows_its_row_whole_and_starts_from_one_nearly_gone() {
        let area = |up, down| ScrollArea {
            rect: [0.0, 40.0, 380.0, 100.0],
            amount: 50.0,
            max: 100.0,
            up,
            down,
        };
        let (down, up) = (FocusDir::Down, FocusDir::Up);
        // The next row is cut by the view's bottom: it scrolls first, unless that's the end.
        let targets: Vec<Rect> = vec![[100.0, 100.0, 270.0, 25.0], [100.0, 125.0, 270.0, 25.0]];
        assert_eq!(
            list_step(targets[0], down, &targets, &[area(true, true)]),
            None
        );
        assert_eq!(
            list_step(targets[0], down, &targets, &[area(true, false)]),
            Some(1)
        );
        // The same at its top.
        let targets: Vec<Rect> = vec![[100.0, 30.0, 270.0, 25.0], [100.0, 55.0, 270.0, 25.0]];
        assert_eq!(
            list_step(targets[1], up, &targets, &[area(true, true)]),
            None
        );
        // A focused row with its last pixels in view is still in the list: going up scrolls,
        // even with something above the list to go to.
        let row: Rect = [100.0, 18.0, 270.0, 25.0];
        let field: Rect = [150.0, 0.0, 150.0, 15.0];
        assert!(area(true, true).holds(&row));
        assert_eq!(list_step(row, up, &[row, field], &[area(true, true)]), None);
        // Above the view altogether, it isn't.
        assert!(!area(true, true).holds(&[100.0, 10.0, 270.0, 25.0]));
    }

    #[test]
    fn a_resize_keeps_the_same_widget() {
        let before: Vec<Rect> = vec![[10.0, 10.0, 20.0, 20.0], [100.0, 10.0, 20.0, 20.0]];
        let after: Vec<Rect> = vec![[300.0, 90.0, 20.0, 20.0], [400.0, 90.0, 20.0, 20.0]];
        let (old, new) = ((200.0, 100.0), (800.0, 400.0));
        // The same count: the same place in the draw order, however far it moved.
        assert_eq!(
            refind_resized(before[0], &before, &after, old, new),
            Some(0)
        );
        // A list showing more rows: the nearest to where it would be.
        let more: Vec<Rect> = vec![
            [30.0, 30.0, 20.0, 20.0],
            [395.0, 35.0, 20.0, 20.0],
            [700.0, 300.0, 20.0, 20.0],
        ];
        assert_eq!(refind_resized(before[1], &before, &more, old, new), Some(1));
        assert_eq!(refind_resized(before[0], &before, &[], old, new), None);
    }

    #[test]
    fn refind_scroll_shift_slider_x_and_nearest() {
        let rects: Vec<Rect> = vec![[0.0, 0.0, 10.0, 10.0], [0.0, 20.0, 10.0, 10.0]];
        assert_eq!(refind([0.0, 20.0, 10.0, 10.0], &rects, 8.0), Some(1));
        assert_eq!(refind([0.0, 24.0, 10.0, 10.0], &rects, 8.0), Some(1));
        assert_eq!(refind([90.0, 90.0, 10.0, 10.0], &rects, 8.0), None);
        let before: Vec<Rect> = (0..5)
            .map(|i| [10.0, 40.0 + 24.0 * i as f32, 100.0, 20.0])
            .chain([[10.0, 200.0, 50.0, 20.0]])
            .collect();
        let after: Vec<Rect> = (0..5)
            .map(|i| [10.0, 16.0 + 24.0 * i as f32, 100.0, 20.0])
            .chain([[10.0, 200.0, 50.0, 20.0]])
            .collect();
        assert_eq!(scroll_shift(&before, &after, true), Some(-24.0));
        assert_eq!(scroll_shift(&before, &after, false), Some(24.0));
        assert_eq!(scroll_shift(&before, &before, true), None);
        assert_eq!(slider_x([14.0, 142.0], 0.0), 14.0);
        assert_eq!(slider_x([14.0, 142.0], 1.0), 156.0);
        let points = [(8.0, 8.0), (26.0, 8.0)];
        assert_eq!(nearest((12.0, 10.0), &points, 9.0), Some(0));
        assert_eq!(nearest((100.0, 100.0), &points, 9.0), None);
    }
}
