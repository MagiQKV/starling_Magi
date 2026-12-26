//! The extras' page, on the settings shell (`settings_shell`), shown as Sunrise Settings' Gameplay
//! page (`sunrise_ui`): which rows it has and what
//! pressing them does. Each one's value and what it does stay in `extras::Item`; the sections crates
//! add (`sunrise_hooks::pages::Place::Extras`) keep theirs.
use crate::{
    extras::{self, Item},
    lang,
    options_ui::Event,
    settings::Settings,
    settings_shell::{self as shell, Binding, Group, Output, Row, Screen, Sheet, Value},
};
use sunrise_hooks::pages::{self as added, Act, Label};

const TITLE: &str = "sunrise.pages.extras";
const ABOUT: &str = "sunrise.pages.extras.tooltip";
/// Its descriptions run long, as tooltips they were: most need more than two lines.
pub(crate) const NOTE_LINES: usize = 5;

/// A row of the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExtraRow {
    Item(Item),
    /// Row `.1` of the section registered page `.0` adds (`Place::Extras`).
    Added(usize, usize),
}

#[cfg(test)]
thread_local! {
    /// A test's own pages, instead of the game's registered ones: each test runs on its thread.
    static TEST_PAGES: std::cell::Cell<Option<&'static [&'static dyn added::Page]>> =
        const { std::cell::Cell::new(None) };
}

/// The pages crates registered, all places.
fn pages() -> &'static [&'static dyn added::Page] {
    #[cfg(test)]
    if let Some(pages) = TEST_PAGES.get() {
        return pages;
    }
    added::engine::all()
}

/// The sections of this page, by their index among the registered pages.
fn sections() -> impl Iterator<Item = (usize, &'static dyn added::Page)> {
    let pages = pages().iter().copied().enumerate();
    pages.filter(|(_, page)| page.place() == added::Place::Extras)
}

fn label_text(label: Label) -> String {
    match label {
        Label::Key(key) => lang::get(key),
        Label::Value(text) => text,
    }
}

/// The page's group named `name`, made at the end if it has none.
fn group_named<'a>(
    groups: &'a mut Vec<Group<ExtraRow>>,
    name: &'static str,
) -> &'a mut Group<ExtraRow> {
    let at = groups.iter().position(|group| group.name == name);
    let at = at.unwrap_or_else(|| {
        groups.push(Group {
            name,
            rows: Vec::new(),
        });
        groups.len() - 1
    });
    &mut groups[at]
}

/// The sections' rows, in the groups their titles and headings name.
fn add_sections(groups: &mut Vec<Group<ExtraRow>>) {
    for (page, section) in sections() {
        let mut rows = Vec::new();
        section.rows(&mut rows);
        let mut name = section.title();
        for (r, row) in rows.into_iter().enumerate() {
            let id = ExtraRow::Added(page, r);
            let row = match row {
                added::Row::Heading(key) => {
                    name = key;
                    continue;
                }
                added::Row::Note(text) => Row::new(id, text, Value::Note).live(false),
                added::Row::Toggle {
                    label, on, active, ..
                } => Row::new(id, lang::get(label), Value::Switch(on)).live(active),
                added::Row::Cycle { label, value } => {
                    Row::new(id, lang::get(label), Value::Choice(label_text(value)))
                }
                added::Row::Slider { label, value, text } => {
                    let position = f64::from(value.clamp(0.0, 1.0));
                    let text = label_text(text);
                    let value = Value::Slider {
                        position,
                        steps: None,
                        text,
                    };
                    Row::new(id, lang::get(label), value)
                }
                added::Row::Button {
                    label,
                    active: true,
                    ..
                } => Row::new(id, lang::get(label), Value::Press),
                added::Row::Key {
                    label, key, active, ..
                } => {
                    let key = crate::keybinds::display_name(&key).plain();
                    let binding = Binding::page_key(page, r, key);
                    Row::new(id, lang::get(label), Value::Binding(binding)).live(active)
                }
                // A row kind newer than this engine.
                _ => continue,
            };
            let row = match section.tooltip(r) {
                Some(about) => row.about(label_text(about)),
                None => row,
            };
            group_named(groups, name).rows.push(row);
        }
    }
}

/// Row `r` of registered page `page` was acted on: the options screen saves when it closes.
fn act(page: usize, r: usize, act: Act) -> Vec<Output> {
    let Some(section) = pages().get(page) else {
        return Vec::new();
    };
    section.act(r, act);
    vec![Output::Event(Event::Changed)]
}

/// Whether row `r` of registered page `page` steps (a switch or a cycle).
fn steps(page: usize, r: usize) -> bool {
    let mut rows = Vec::new();
    if let Some(section) = pages().get(page) {
        section.rows(&mut rows);
    }
    matches!(
        rows.get(r),
        Some(added::Row::Toggle { active: true, .. } | added::Row::Cycle { .. })
    )
}

/// An extra's row: a key's binding, a switch or a choice, greyed while its parent is off.
pub(crate) fn item_row(item: Item, s: &Settings) -> Row<ExtraRow> {
    let e = &s.extras;
    let value = match (item.key_name(), item.switch(e)) {
        (Some(key), _) => Value::Binding(Binding::key(key, item.value(e))),
        (None, Some(on)) => Value::Switch(on),
        (None, None) => Value::Choice(item.value(e)),
    };
    // A setting of a switch that is off does nothing, so it is greyed out.
    let live = item
        .parent()
        .is_none_or(|parent| parent.switch(e) != Some(false));
    Row::new(ExtraRow::Item(item), item.caption_text(), value)
        .about(item.description_text())
        .live(live)
}

/// The page itself holds nothing: everything it shows is in the settings.
#[derive(Default)]
pub(crate) struct ExtrasScreen;

impl Screen for ExtrasScreen {
    type Page = ();
    type Row = ExtraRow;
    fn title(&self) -> &'static str {
        TITLE
    }
    fn note_lines(&self) -> usize {
        NOTE_LINES
    }
    /// The rows read the extras and the sections' rows.
    fn stamp(&self, s: &Settings) -> u64 {
        let mut added = Vec::new();
        for (_, section) in sections() {
            section.rows(&mut added);
        }
        shell::stamp_of(&(&s.extras, added))
    }
    fn sheets(&self, s: &Settings) -> Vec<Sheet<(), ExtraRow>> {
        let mut groups = Vec::new();
        for row in extras::rows() {
            match row {
                Err(name) => groups.push(Group {
                    name,
                    rows: Vec::new(),
                }),
                Ok(item) => {
                    if let Some(group) = groups.last_mut() {
                        group.rows.push(item_row(item, s));
                    }
                }
            }
        }
        add_sections(&mut groups);
        vec![Sheet::new((), lang::get(TITLE), lang::get(ABOUT), groups)]
    }
    fn press(&mut self, s: &mut Settings, row: ExtraRow, back: bool) -> Vec<Output> {
        match row {
            ExtraRow::Item(item) => {
                item.cycle(&mut s.extras);
                vec![Output::Event(Event::Changed)]
            }
            ExtraRow::Added(page, r) => {
                act(page, r, if back { Act::PressBack } else { Act::Press })
            }
        }
    }
    fn slide(&mut self, _s: &mut Settings, row: ExtraRow, position: f64) {
        if let ExtraRow::Added(page, r) = row {
            act(page, r, Act::Slide(position as f32));
        }
    }
    /// With the wheel extra on, the wheel over a built-in item changes it, without a click; a
    /// registered row that steps does the same, and other rows let the list scroll.
    fn wheel_step(&mut self, s: &mut Settings, row: ExtraRow, back: bool) -> Option<Vec<Output>> {
        match row {
            ExtraRow::Item(item) => {
                item.cycle(&mut s.extras);
                Some(vec![Output::Event(Event::Changed)])
            }
            ExtraRow::Added(page, r) if steps(page, r) => {
                Some(act(page, r, if back { Act::PressBack } else { Act::Press }))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_shell::{Hosted, Shell};

    const SIZE: (f32, f32) = (854.0, 480.0);

    fn rows_of(s: &Settings) -> Vec<Row<ExtraRow>> {
        let sheets = ExtrasScreen.sheets(s);
        let groups = sheets.into_iter().flat_map(|sheet| sheet.groups);
        groups.flat_map(|group| group.rows).collect()
    }

    /// A section with one key row.
    struct KeyRow;
    impl added::Page for KeyRow {
        fn id(&self) -> &'static str {
            "test.key"
        }
        fn title(&self) -> &'static str {
            "sunrise.extras.header.chat"
        }
        fn place(&self) -> added::Place {
            added::Place::Extras
        }
        fn rows(&self, rows: &mut Vec<added::Row>) {
            rows.push(added::Row::key("test.key.row", "key.keyboard.r"));
        }
        fn act(&self, _: usize, act: Act) {
            panic!("the key row waits for a key, it heard {act:?}");
        }
    }

    /// A section's key row binds by its page and row instead of cycling; the wheel leaves it be.
    #[test]
    fn a_sections_key_row_waits_for_a_key() {
        use crate::settings_shell::Capture;
        static KEY_ROW: KeyRow = KeyRow;
        static PAGES: [&dyn added::Page; 1] = [&KEY_ROW];
        TEST_PAGES.set(Some(&PAGES));
        let mut s = Settings::default();
        let mut shell = Shell::<ExtrasScreen>::default();
        let row = ExtraRow::Added(0, 0);
        let at = shell.point_at(&s, SIZE, row);
        assert_eq!(
            shell.click(&mut s, at, SIZE, false, false, false),
            vec![
                Output::Event(Event::ButtonClick),
                Output::Bind(Capture::Page(0, 0))
            ]
        );
        assert_eq!(ExtrasScreen.wheel_step(&mut s, row, true), None);
    }

    /// #3202: smooth chat moves a line in, but the indicator bar colours its left edge whether
    /// it slides or not, so the row is live and toggles with smooth chat off.
    #[test]
    fn the_message_indicator_toggles_while_smooth_chat_is_off() {
        let mut s = Settings::default();
        assert!(!s.extras.chat_animation, "smooth chat starts off");
        assert!(s.extras.chat_indicator, "the indicator starts on");
        let row = ExtraRow::Item(Item::ChatIndicator);
        assert!(rows_of(&s).iter().find(|r| r.id == row).unwrap().live);
        let mut shell = Shell::<ExtrasScreen>::default();
        let at = shell.point_at(&s, SIZE, row);
        assert!(
            !shell
                .click(&mut s, at, SIZE, false, false, false)
                .is_empty()
        );
        assert!(!s.extras.chat_indicator);
    }

    #[test]
    fn the_wheel_flips_a_switch() {
        let mut s = Settings::default();
        let mut screen = ExtrasScreen;
        let row = ExtraRow::Item(Item::OwnNameTag);
        assert_eq!(
            screen.wheel_step(&mut s, row, true),
            Some(vec![Output::Event(Event::Changed)])
        );
        assert!(s.extras.own_name_tag);
    }

    /// Extras has no Undo: a change leaves none to press or reach.
    #[test]
    fn a_change_on_extras_leaves_no_undo() {
        use crate::settings_shell::{Columns, Target};
        use winit::keyboard::KeyCode as K;
        let mut s = Settings::default();
        let mut shell = Shell::<ExtrasScreen>::default();
        let at = shell.point_at(&s, SIZE, ExtraRow::Item(Item::OwnNameTag));
        assert!(
            !shell
                .click(&mut s, at, SIZE, false, false, false)
                .is_empty()
        );
        assert!(s.extras.own_name_tag && !shell.changed());
        let cols = Columns::of(SIZE.0, SIZE.1).with_note_lines(NOTE_LINES);
        let [x, y, ..] = cols.button(1);
        assert!(
            shell
                .click(&mut s, (x + 2.0, y + 2.0), SIZE, false, false, false)
                .is_empty()
        );
        assert!(s.extras.own_name_tag);
        let reached = (0..100).any(|_| {
            shell.key(&mut s, K::Tab, None, false, SIZE);
            shell.focused() == Some(Target::Undo)
        });
        assert!(!reached);
    }

    /// A page with no page list has Done under the search field: Down goes to the first row
    /// instead, from the keys and, as the frame declares it, from a controller's focus.
    #[test]
    fn down_from_the_search_field_lands_on_the_first_row() {
        use crate::{hud::HudBatch, settings_shell::Columns, ui};
        use winit::keyboard::KeyCode as K;
        let atlas = crate::hud::HudAtlas::build(
            &crate::resource_source::ResourceSource::directory("/nonexistent".into()),
        )
        .unwrap();
        let mut s = Settings::default();
        let mut shell = Shell::<ExtrasScreen>::default();
        let mut batch = HudBatch::scratch([1708, 960]);
        shell.draw_test_frame(
            &s,
            &mut batch,
            &atlas,
            (0.0, 0.0),
            false,
            None,
            &mut |_, _| {},
        );
        crate::widgets::end_frame(1);
        let size = (batch.width, batch.height);
        let cols = Columns::of(size.0, size.1).with_note_lines(NOTE_LINES);
        // The first extra's row.
        let first = ExtraRow::Item(Item::OwnNameTag);
        let at = shell.point_at(&s, size, first);
        let [x, y, w, h] = crate::widgets::linked_step(cols.search(), true).unwrap();
        assert!(ui::hovered(at, x, y, w, h));
        assert_eq!(crate::widgets::linked_step(cols.search(), false), None);
        let [x, y, w, h] = cols.search();
        shell.click(
            &mut s,
            (x + w / 2.0, y + h / 2.0),
            size,
            false,
            false,
            false,
        );
        shell.key(&mut s, K::ArrowDown, None, false, size);
        assert_eq!(shell.focused_row(), Some(first));
    }

    /// A section with a switch in the page's Multiplayer group, then a heading of its own with a
    /// number that steps either way, a note and a volume.
    struct Section {
        on: std::sync::Mutex<bool>,
        step: std::sync::Mutex<i32>,
        volume: std::sync::Mutex<f32>,
    }
    impl added::Page for Section {
        fn id(&self) -> &'static str {
            "test.section"
        }
        fn title(&self) -> &'static str {
            "sunrise.extras.header.multiplayer"
        }
        fn place(&self) -> added::Place {
            added::Place::Extras
        }
        fn rows(&self, rows: &mut Vec<added::Row>) {
            rows.push(added::Row::toggle(
                "test.section.switch",
                *self.on.lock().unwrap(),
            ));
            rows.push(added::Row::Heading("test.section.heading"));
            rows.push(added::Row::Cycle {
                label: "test.section.step",
                value: Label::Value(self.step.lock().unwrap().to_string()),
            });
            rows.push(added::Row::Note("a note".into()));
            rows.push(added::Row::Slider {
                label: "test.section.volume",
                value: *self.volume.lock().unwrap(),
                text: Label::Value(String::new()),
            });
        }
        fn act(&self, row: usize, act: Act) {
            match (row, act) {
                (0, Act::Press | Act::PressBack) => {
                    let mut on = self.on.lock().unwrap();
                    *on = !*on;
                }
                (2, Act::Press) => *self.step.lock().unwrap() += 1,
                (2, Act::PressBack) => *self.step.lock().unwrap() -= 1,
                (4, Act::Slide(v)) => *self.volume.lock().unwrap() = v,
                _ => {}
            }
        }
    }

    /// A page for Sunrise Settings: never on Extras.
    struct Elsewhere;
    impl added::Page for Elsewhere {
        fn id(&self) -> &'static str {
            "test.elsewhere"
        }
        fn title(&self) -> &'static str {
            "test.elsewhere"
        }
        fn place(&self) -> added::Place {
            added::Place::SunriseSettings
        }
        fn rows(&self, rows: &mut Vec<added::Row>) {
            rows.push(added::Row::button("test.elsewhere.button"));
        }
        fn act(&self, _: usize, _: Act) {}
    }

    fn with_section() -> &'static Section {
        let section: &'static Section = Box::leak(Box::new(Section {
            on: false.into(),
            step: 0.into(),
            volume: 0.5.into(),
        }));
        let pages: &'static [&'static dyn added::Page] = Box::leak(Box::new([
            &Elsewhere as &dyn added::Page,
            section as &dyn added::Page,
        ]));
        TEST_PAGES.set(Some(pages));
        section
    }

    /// The section's first row joins the page's own Multiplayer group, after its rows; its heading
    /// starts a group after the page's; a page for elsewhere adds nothing.
    #[test]
    fn a_section_joins_the_group_its_title_names_and_heads_its_own() {
        with_section();
        let s = Settings::default();
        let sheets = ExtrasScreen.sheets(&s);
        let groups = &sheets[0].groups;
        let ids = |name: &str| -> Vec<ExtraRow> {
            let group = groups.iter().find(|g| g.name == name).unwrap();
            group.rows.iter().map(|r| r.id).collect()
        };
        let multiplayer = ids("sunrise.extras.header.multiplayer");
        assert_eq!(multiplayer.last(), Some(&ExtraRow::Added(1, 0)));
        assert_eq!(groups.last().unwrap().name, "test.section.heading");
        let own = [
            ExtraRow::Added(1, 2),
            ExtraRow::Added(1, 3),
            ExtraRow::Added(1, 4),
        ];
        assert_eq!(ids("test.section.heading"), own);
        let all = rows_of(&s);
        assert!(!all.iter().any(|r| matches!(r.id, ExtraRow::Added(0, _))));
    }

    /// A page with a greyed switch and a greyed key.
    struct Greyed;
    impl added::Page for Greyed {
        fn id(&self) -> &'static str {
            "test.greyed"
        }
        fn title(&self) -> &'static str {
            "sunrise.extras.header.multiplayer"
        }
        fn place(&self) -> added::Place {
            added::Place::Extras
        }
        fn rows(&self, rows: &mut Vec<added::Row>) {
            rows.push(added::Row::toggle("test.greyed.switch", true).active(false));
            rows.push(added::Row::key("test.greyed.key", "key.keyboard.z").active(false));
        }
        fn act(&self, _: usize, _: Act) {
            panic!("a greyed row heard an act");
        }
    }

    /// A registered switch or key that is inactive is drawn greyed, and a press does nothing.
    #[test]
    fn an_inactive_registered_switch_and_key_are_greyed() {
        static GREYED: Greyed = Greyed;
        static PAGES: [&dyn added::Page; 1] = [&GREYED];
        TEST_PAGES.set(Some(&PAGES));
        let s = Settings::default();
        let all = rows_of(&s);
        for r in 0..2 {
            let row = all.iter().find(|x| x.id == ExtraRow::Added(0, r)).unwrap();
            assert!(!row.live, "row {r} is greyed");
        }
        assert!(!steps(0, 0));
        let mut shell = Shell::<ExtrasScreen>::default();
        // Only the greyed rows are listed, so they are on screen for the click, frame and keys.
        shell.set_search("test.greyed");
        let at = shell.point_at(&s, SIZE, ExtraRow::Added(0, 0));
        let mut s = s;
        assert!(
            shell
                .click(&mut s, at, SIZE, false, false, false)
                .is_empty()
        );
        let switch_at = shell.point_at(&s, SIZE, ExtraRow::Added(0, 0));
        let key_at = shell.point_at(&s, SIZE, ExtraRow::Added(0, 1));
        let atlas = crate::hud::HudAtlas::build(
            &crate::resource_source::ResourceSource::directory("/nonexistent".into()),
        )
        .unwrap();
        let mut batch = crate::hud::HudBatch::scratch([1708, 960]);
        shell.draw_test_frame(
            &s,
            &mut batch,
            &atlas,
            (0.0, 0.0),
            false,
            None,
            &mut |_, _| {},
        );
        crate::widgets::end_frame(1);
        let greyed: Vec<_> = crate::widgets::last_labelled()
            .into_iter()
            .filter(|w| w.label.contains("test.greyed"))
            .collect();
        assert_eq!(greyed.len(), 2, "both rows are drawn: {greyed:?}");
        assert!(
            greyed.iter().all(|w| !w.enabled),
            "drawn disabled: {greyed:?}"
        );
        let targets = crate::widgets::last_targets();
        for (x, y) in [switch_at, key_at] {
            assert!(
                !targets.iter().any(|t| {
                    let [tx, ty, tw, th] = t.rect;
                    x >= tx && x < tx + tw && y >= ty && y < ty + th
                }),
                "no controller target at ({x}, {y})"
            );
        }
        let size = (batch.width, batch.height);
        for _ in 0..60 {
            shell.key(
                &mut s,
                winit::keyboard::KeyCode::ArrowDown,
                None,
                false,
                size,
            );
            let at = shell.focused_row();
            assert_ne!(at, Some(ExtraRow::Added(0, 0)));
            assert_ne!(at, Some(ExtraRow::Added(0, 1)));
        }
    }

    /// A click flips the switch, a Shift click steps the number back, the wheel steps it, and the
    /// note takes no click; the rows show what the section holds after each.
    #[test]
    fn a_sections_rows_act_on_it() {
        let section = with_section();
        let mut s = Settings::default();
        let mut shell = Shell::<ExtrasScreen>::default();
        let switch = ExtraRow::Added(1, 0);
        let at = shell.point_at(&s, SIZE, switch);
        assert!(
            !shell
                .click(&mut s, at, SIZE, false, false, false)
                .is_empty()
        );
        assert!(*section.on.lock().unwrap());
        let value = |s: &Settings, id| rows_of(s).into_iter().find(|r| r.id == id).unwrap().value;
        assert_eq!(value(&s, switch), Value::Switch(true));
        let step = ExtraRow::Added(1, 2);
        let mut screen = ExtrasScreen;
        screen.press(&mut s, step, true);
        assert_eq!(value(&s, step), Value::Choice("-1".into()));
        assert!(screen.wheel_step(&mut s, step, false).is_some());
        assert_eq!(*section.step.lock().unwrap(), 0);
        assert_eq!(
            screen.wheel_step(&mut s, ExtraRow::Added(1, 3), false),
            None
        );
        let note = shell.point_at(&s, SIZE, ExtraRow::Added(1, 3));
        assert!(
            shell
                .click(&mut s, note, SIZE, false, false, false)
                .is_empty()
        );
        screen.slide(&mut s, ExtraRow::Added(1, 4), 0.25);
        assert_eq!(*section.volume.lock().unwrap(), 0.25);
    }

    /// A switch row shows its state on screen: vanilla's empty check box while off, the ticked one
    /// once a click turns it on (#3715).
    #[test]
    fn a_switch_row_draws_the_check_box_of_its_state() {
        use crate::graphics_style::{drew_sprite, widget_atlas};
        let section = with_section();
        let atlas = widget_atlas();
        crate::hud::take_gui_sprite_misses();
        let mut s = Settings::default();
        let mut shell = Shell::<ExtrasScreen>::default();
        shell.set_search("test.section.switch");
        let switch = ExtraRow::Added(1, 0);
        let frame = |shell: &mut Shell<ExtrasScreen>, s: &Settings| {
            let mut batch = crate::hud::HudBatch::scratch([1708, 960]);
            shell.draw_test_frame(
                s,
                &mut batch,
                &atlas,
                (0.0, 0.0),
                false,
                None,
                &mut |_, _| {},
            );
            crate::widgets::end_frame(1);
            let drew = |ids: [&str; 2]| ids.iter().any(|id| drew_sprite(&batch, &atlas, id));
            let off = drew(["widget/checkbox", "widget/checkbox_highlighted"]);
            let on = drew([
                "widget/checkbox_selected",
                "widget/checkbox_selected_highlighted",
            ]);
            (off, on)
        };
        assert_eq!(frame(&mut shell, &s), (true, false), "off: the empty box");
        let at = shell.point_at(&s, SIZE, switch);
        assert!(
            !shell
                .click(&mut s, at, SIZE, false, false, false)
                .is_empty()
        );
        assert!(*section.on.lock().unwrap());
        assert_eq!(frame(&mut shell, &s), (false, true), "on: the ticked box");
        assert_eq!(crate::hud::take_gui_sprite_misses(), Vec::<String>::new());
    }
}
