//! The pages crates add to the options screens: a native mod's settings page (its keys and
//! buttons), and the pages crates above the engine register (`sunrise_hooks::pages`, docs/layers.md
//! "Platform registries"), whose entries are on Sunrise Settings' Extras page (`sunrise_ui`). Kept
//! out of options_ui.rs.
use super::*;
use sunrise_hooks::pages as added;

/// `selected_key` while a registered page's key waits (`selected_page_key`).
pub(super) const PAGE_KEY: &str = "sunrise.pageKey";

/// A registered page's key row by what names it, its page's id and its label, so a row that moves, greys or goes
/// while it waits never takes another row's key. A page's key-row labels must therefore be unique: two key rows
/// with one label on a page cannot be told apart, and the first one is found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PageKey {
    page: &'static str,
    label: &'static str,
}

/// Row `r` of registered page `page` as a [`PageKey`], when it is an active key row.
pub(super) fn page_key_at(page: usize, r: usize) -> Option<PageKey> {
    let registered = registered().get(page)?;
    let mut rows = Vec::new();
    registered.rows(&mut rows);
    match rows.get(r) {
        Some(added::Row::Key {
            label,
            active: true,
            ..
        }) => Some(PageKey {
            page: registered.id(),
            label,
        }),
        _ => None,
    }
}

/// Where `key` is now (page, row), while it is still an active key row.
pub(super) fn find_page_key(key: PageKey) -> Option<(usize, usize)> {
    let page = registered().iter().position(|p| p.id() == key.page)?;
    let mut rows = Vec::new();
    registered()[page].rows(&mut rows);
    let r = rows.iter().position(
        |row| matches!(row, added::Row::Key { label, active: true, .. } if *label == key.label),
    )?;
    Some((page, r))
}

#[cfg(test)]
thread_local! {
    /// A test's own pages, instead of the game's registered ones: each test runs on its thread.
    pub(crate) static TEST_PAGES: std::cell::Cell<Option<&'static [&'static dyn added::Page]>> =
        const { std::cell::Cell::new(None) };
}

/// The pages crates registered: Sunrise Settings' Extras page opens those for it
/// (`Page::Added`, by their index here).
pub(super) fn registered() -> &'static [&'static dyn added::Page] {
    #[cfg(test)]
    if let Some(pages) = TEST_PAGES.get() {
        return pages;
    }
    added::engine::all()
}

/// A registered page's title (a translation key).
pub(super) fn title(page: usize) -> &'static str {
    registered().get(page).map_or("", |p| p.title())
}

/// Row `r` of a registered page, as it is now.
fn row(page: usize, r: usize) -> Option<added::Row> {
    let mut rows = Vec::new();
    registered().get(page)?.rows(&mut rows);
    rows.into_iter().nth(r)
}

/// A registered page's slider ([`Opt::Page`]): its caption (a translation key).
pub(super) fn slider_caption(page: usize, r: usize) -> &'static str {
    match row(page, r) {
        Some(added::Row::Slider { label, .. }) => label,
        _ => "",
    }
}

/// A registered page's slider: its position.
pub(super) fn slider_kind(page: usize, r: usize) -> Kind {
    match row(page, r) {
        Some(added::Row::Slider { value, .. }) => Kind::Slider(f64::from(value.clamp(0.0, 1.0))),
        _ => Kind::Cycle,
    }
}

/// A registered page's slider: the value its message shows after the caption.
pub(super) fn slider_text(page: usize, r: usize) -> Text {
    match row(page, r) {
        Some(added::Row::Slider { text, .. }) => label_text(text),
        _ => Text::empty(),
    }
}

/// A registered page's slider moved.
pub(super) fn slide(page: usize, r: usize, value: f32) {
    if let Some(registered) = registered().get(page) {
        registered.act(r, added::Act::Slide(value));
    }
}

/// What a registered page's row says on hover.
pub(super) fn tooltip(page: usize, r: usize) -> Option<Text> {
    registered().get(page)?.tooltip(r).map(label_text)
}

/// What a button opening one of Sunrise's pages says on hover.
pub(super) fn sunrise_page_tooltip(page: Page) -> Option<&'static str> {
    Some(match page {
        Page::Sunrise => "sunrise.pages.settings.tooltip",
        Page::Agent => "sunrise.pages.agent.tooltip",
        Page::GpuDrivers => "sunrise.pages.gpu_drivers.tooltip",
        Page::Mods => "sunrise.pages.mods.tooltip",
        Page::Music => "sunrise.pages.music.tooltip",
        _ => return None,
    })
}

fn label_text(label: added::Label) -> Text {
    match label {
        added::Label::Key(key) => tr(key),
        added::Label::Value(value) => Text::literal(value),
    }
}

impl OptionsUi {
    /// A registered page's rows, asked of it each time the page is drawn.
    pub(super) fn added_rows(&self, page: usize) -> Vec<Row> {
        let Some(registered) = registered().get(page) else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        registered.rows(&mut rows);
        let mut out = Vec::new();
        // The row a half-width button started, waiting for the next to sit beside it.
        let mut half_open = false;
        for (r, row) in rows.into_iter().enumerate() {
            match row {
                // Wrapped as the engine's own notes; space is for pages drawn as a screen.
                added::Row::Text { text, .. } => {
                    out.extend(wrap(&text, 64).into_iter().map(Row::Note))
                }
                added::Row::Space(_) | added::Row::Field { .. } => continue,
                added::Row::Button {
                    label,
                    active,
                    half: true,
                    ..
                } => {
                    let mut half = button(0.0, 0.0, 150.0, tr(label), Act::PageRow(page, r));
                    if !active {
                        half = inactive(half);
                    }
                    match out.last_mut() {
                        Some(Row::Buttons(_, second @ None)) if half_open => *second = Some(half),
                        _ => out.push(Row::Buttons(half, None)),
                    }
                    half_open = !half_open;
                    continue;
                }
                row => out.push(self.added_row(page, r, row)),
            }
            half_open = false;
        }
        out
    }

    fn added_row(&self, page: usize, r: usize, row: added::Row) -> Row {
        let act = Act::PageRow(page, r);
        let wide = |label: Text| Row::Buttons(button(0.0, 0.0, 310.0, label, act.clone()), None);
        match row {
            added::Row::Heading(key) => Row::Heading(key.to_owned()),
            added::Row::Note(text) => Row::Note(text),
            added::Row::Toggle {
                label, on, active, ..
            } => {
                let wide = button(0.0, 0.0, 310.0, generic(label, on_off(on)), act);
                Row::Buttons(if active { wide } else { inactive(wide) }, None)
            }
            added::Row::Cycle { label, value } => wide(generic(label, label_text(value))),
            added::Row::Slider { .. } => Row::Big(Opt::Page(page, r)),
            added::Row::Button { label, active, .. } => {
                let wide = button(0.0, 0.0, 310.0, tr(label), act);
                Row::Buttons(if active { wide } else { inactive(wide) }, None)
            }
            added::Row::Key {
                label, key, active, ..
            } => {
                let mut message = keybinds::display_name(&key);
                let waiting = self.selected_page_key.is_some_and(|k| {
                    k.label == label && registered().get(page).is_some_and(|p| p.id() == k.page)
                });
                if self.selected_key == Some(PAGE_KEY) && waiting {
                    message = Text::literal("> ")
                        .append(message.with_color(text::WHITE))
                        .append(" <")
                        .with_color(text::YELLOW);
                }
                let caption = button(0.0, 0.0, 150.0, tr(label), Act::None);
                let change = button(0.0, 0.0, 150.0, message, act);
                let change = if active { change } else { inactive(change) };
                Row::Buttons(inactive(caption), Some(change))
            }
            // A row kind newer than this engine: shown empty.
            _ => Row::Note(String::new()),
        }
    }

    /// A registered page's row was pressed: a key row waits for a key, any other row hears it.
    pub(super) fn page_act(&mut self, page: usize, r: usize, shift: bool) -> Vec<Event> {
        let Some(registered) = registered().get(page) else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        registered.rows(&mut rows);
        match rows.get(r) {
            Some(
                added::Row::Toggle { active: false, .. } | added::Row::Key { active: false, .. },
            ) => Vec::new(),
            Some(added::Row::Key { .. }) => {
                self.selected_page_key = page_key_at(page, r);
                self.selected_key = self.selected_page_key.map(|_| PAGE_KEY);
                Vec::new()
            }
            Some(_) => {
                registered.act(
                    r,
                    if shift {
                        added::Act::PressBack
                    } else {
                        added::Act::Press
                    },
                );
                vec![Event::Changed]
            }
            None => Vec::new(),
        }
    }

    /// A key's wait ends when its row is no longer an active key, on whatever page it waits; and when the open
    /// registered page's rows changed since its layout was made (a row greyed, a value moved), it is laid out again.
    pub(super) fn refresh_added_rows(&mut self) {
        self.end_stale_page_key();
        let Page::Added(i) = self.page() else {
            return;
        };
        let Some(page) = registered().get(i) else {
            return;
        };
        let mut rows = Vec::new();
        page.rows(&mut rows);
        if rows == self.added_seen {
            return;
        }
        self.added_seen = rows;
        self.relayout();
    }

    /// Ends a page key's wait whose row is no longer an active key. Shell screens (Extras) never lay out through
    /// `refresh_added_rows`, so their input calls this before it treats a pressed key or button as the binding.
    pub(super) fn end_stale_page_key(&mut self) {
        if self.selected_key == Some(PAGE_KEY)
            && self.selected_page_key.and_then(find_page_key).is_none()
        {
            self.selected_key = None;
            self.selected_page_key = None;
            self.relayout();
        }
    }

    /// Binds the waiting key row where it is now, found again by its page and label: a row that went inactive or
    /// away while it waited hears nothing.
    pub(super) fn bind_page_key(&mut self, value: String) -> Vec<Event> {
        let Some((i, k)) = self.selected_page_key.take().and_then(find_page_key) else {
            return Vec::new();
        };
        registered()[i].act(k, added::Act::Bind(value));
        vec![Event::Changed]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A page with a heading, a switch, a number that steps either way, a key and a volume.
    struct Sample {
        on: Mutex<bool>,
        step: Mutex<i32>,
        key: Mutex<String>,
        volume: Mutex<f32>,
    }

    impl added::Page for Sample {
        fn id(&self) -> &'static str {
            "test.sample"
        }
        fn title(&self) -> &'static str {
            "test.sample.title"
        }
        fn place(&self) -> added::Place {
            added::Place::SunriseSettings
        }
        fn rows(&self, rows: &mut Vec<added::Row>) {
            rows.push(added::Row::Heading("test.sample.heading"));
            rows.push(added::Row::toggle(
                "test.sample.switch",
                *self.on.lock().unwrap(),
            ));
            rows.push(added::Row::Cycle {
                label: "test.sample.step",
                value: added::Label::Value(self.step.lock().unwrap().to_string()),
            });
            rows.push(added::Row::key(
                "test.sample.key",
                self.key.lock().unwrap().clone(),
            ));
            let volume = *self.volume.lock().unwrap();
            rows.push(added::Row::Slider {
                label: "test.sample.volume",
                value: volume,
                text: added::Label::Value(format!("{}%", (volume * 100.0).round())),
            });
        }
        fn act(&self, row: usize, act: added::Act) {
            match (row, act) {
                (1, added::Act::Press) => {
                    let mut on = self.on.lock().unwrap();
                    *on = !*on;
                }
                (2, added::Act::Press) => *self.step.lock().unwrap() += 1,
                (2, added::Act::PressBack) => *self.step.lock().unwrap() -= 1,
                (3, added::Act::Bind(key)) => *self.key.lock().unwrap() = key,
                (4, added::Act::Slide(v)) => *self.volume.lock().unwrap() = v,
                other => panic!("row and act the page doesn't expect: {other:?}"),
            }
        }
        fn tooltip(&self, row: usize) -> Option<added::Label> {
            (row == 1).then_some(added::Label::Key("test.sample.switch.tooltip"))
        }
    }

    static SAMPLE: Sample = Sample {
        on: Mutex::new(false),
        step: Mutex::new(0),
        key: Mutex::new(String::new()),
        volume: Mutex::new(0.0),
    };
    static PAGES: [&dyn added::Page; 1] = [&SAMPLE];

    /// Clicks the active button that does `act`, with Shift held or not.
    fn press(ui: &mut OptionsUi, s: &mut Settings, act: Act, shift: bool) -> Vec<Event> {
        let size = (480.0, 240.0);
        let (widgets, ..) = ui.layout(s, size.0, size.1);
        let (x, y) = widgets
            .iter()
            .find_map(|w| match &w.kind {
                WKind::Button {
                    act: a,
                    active: true,
                    ..
                } if *a == act => Some((w.x + 1.0, w.y + 1.0)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no button does {act:?}"));
        ui.shift = shift;
        let atlas = super::super::tests::atlas();
        ui.click(s, &atlas, x, y, size, [480, 240], false, false)
    }

    #[test]
    fn a_registered_page_opens_from_sunrise_settings_and_hears_its_rows() {
        let mut s = Settings::default();
        TEST_PAGES.set(Some(&PAGES));
        let mut ui = OptionsUi::default();
        // Its row on Sunrise Settings' Extras page opens it.
        ui.show(Page::Sunrise);
        ui.sunrise.show(crate::sunrise_ui::Tab::Extras);
        let size = (480.0, 240.0);
        let row = crate::sunrise_ui::SunriseRow::Open(Page::Added(0));
        let at = ui.sunrise.point_at(&s, size, row);
        let atlas = super::super::tests::atlas();
        ui.click(&mut s, &atlas, at.0, at.1, size, [480, 240], false, false);
        assert_eq!(ui.page(), Page::Added(0));
        // Rows: the heading (0), the switch (1), the step (2), the key (3).
        let events = press(&mut ui, &mut s, Act::PageRow(0, 1), false);
        assert_eq!(
            events.last(),
            Some(&Event::Changed),
            "the settings get saved"
        );
        assert!(*SAMPLE.on.lock().unwrap());
        press(&mut ui, &mut s, Act::PageRow(0, 2), false);
        press(&mut ui, &mut s, Act::PageRow(0, 2), true);
        press(&mut ui, &mut s, Act::PageRow(0, 2), true);
        assert_eq!(*SAMPLE.step.lock().unwrap(), -1, "Shift steps back");
        // A key row waits for the next key, as on Key Binds, and the page gets its name.
        press(&mut ui, &mut s, Act::PageRow(0, 3), false);
        let events = ui.key(&mut s, &atlas, winit::keyboard::KeyCode::KeyZ, None);
        assert_eq!(events, [Event::Changed]);
        assert_eq!(*SAMPLE.key.lock().unwrap(), "key.keyboard.z");
        assert_eq!(ui.selected_key, None);
        // The volume is one of the screen's own sliders: dragged to its middle, then let go.
        let (widgets, ..) = ui.layout(&s, size.0, size.1);
        let slider = widgets
            .iter()
            .find(|w| {
                matches!(
                    w.kind,
                    WKind::Slider {
                        opt: Opt::Page(0, 4),
                        ..
                    }
                )
            })
            .expect("the volume's slider");
        let (x, y) = (slider.x + slider.w / 2.0, slider.y + 1.0);
        ui.click(&mut s, &atlas, x, y, size, [480, 240], false, false);
        let volume = *SAMPLE.volume.lock().unwrap();
        assert!((0.45..0.55).contains(&volume), "{volume}");
        assert!(ui.release().contains(&Event::Changed));
        // The slider shows the page's value once let go.
        let (widgets, ..) = ui.layout(&s, size.0, size.1);
        let shown = widgets.iter().find_map(|w| match w.kind {
            WKind::Slider {
                opt: Opt::Page(0, 4),
                value,
                ..
            } => Some(value),
            _ => None,
        });
        assert_eq!(shown, Some(volume));
        // The page's tooltip for its switch.
        let switch = widgets
            .iter()
            .find(|w| {
                matches!(
                    &w.kind,
                    WKind::Button {
                        act: Act::PageRow(0, 1),
                        ..
                    }
                )
            })
            .expect("the switch");
        assert_eq!(
            tooltip_text(&s, switch).map(|t| t.plain()),
            Some(tr("test.sample.switch.tooltip").plain())
        );
    }

    /// Text, a grey note, space, two half buttons (the second inactive) and a footer button.
    struct Shaped(Mutex<Vec<usize>>);

    impl added::Page for Shaped {
        fn id(&self) -> &'static str {
            "test.shaped"
        }
        fn title(&self) -> &'static str {
            "test.shaped.title"
        }
        fn place(&self) -> added::Place {
            added::Place::SunriseSettings
        }
        fn rows(&self, rows: &mut Vec<added::Row>) {
            rows.push(added::Row::text("ABCDE-FGHIJ").groups());
            rows.push(added::Row::text("grey").quiet());
            rows.push(added::Row::Space(6));
            rows.push(added::Row::button("test.shaped.copy").half());
            rows.push(added::Row::button("test.shaped.stop").half().active(false));
            rows.push(added::Row::button("test.shaped.help").footer());
        }
        fn act(&self, row: usize, _: added::Act) {
            self.0.lock().unwrap().push(row);
        }
    }

    static SHAPED: Shaped = Shaped(Mutex::new(Vec::new()));
    static SHAPED_PAGES: [&dyn added::Page; 1] = [&SHAPED];

    #[test]
    fn half_buttons_share_a_row_and_an_inactive_one_is_never_pressed() {
        let mut s = Settings::default();
        TEST_PAGES.set(Some(&SHAPED_PAGES));
        let ui = OptionsUi::default();
        let rows = ui.added_rows(0);
        // The two texts as notes (space shows nothing here), the halves on one row, the
        // footer button below them (the settings shell has no footer of its own).
        assert!(matches!(&rows[0], Row::Note(t) if t == "ABCDE-FGHIJ"));
        assert!(matches!(&rows[1], Row::Note(t) if t == "grey"));
        let Row::Buttons(copy, Some(stop)) = &rows[2] else {
            panic!("the halves sit side by side: {:?}", rows.len());
        };
        assert_eq!((copy.w, stop.w), (150.0, 150.0));
        assert!(matches!(&rows[3], Row::Buttons(help, None) if help.w == 310.0));
        assert_eq!(rows.len(), 4);
        let mut ui = ui;
        ui.show(Page::Added(0));
        press(&mut ui, &mut s, Act::PageRow(0, 3), false);
        press(&mut ui, &mut s, Act::PageRow(0, 5), false);
        let (widgets, ..) = ui.layout(&s, 480.0, 240.0);
        let stop = widgets
            .iter()
            .find(|w| {
                matches!(
                    &w.kind,
                    WKind::Button {
                        act: Act::PageRow(0, 4),
                        ..
                    }
                )
            })
            .expect("Stop is drawn");
        let atlas = super::super::tests::atlas();
        ui.click(
            &mut s,
            &atlas,
            stop.x + 1.0,
            stop.y + 1.0,
            (480.0, 240.0),
            [480, 240],
            false,
            false,
        );
        assert_eq!(
            *SHAPED.0.lock().unwrap(),
            [3, 5],
            "the inactive half heard nothing"
        );
    }

    /// A greyed switch and a greyed key.
    struct Greyed;
    impl added::Page for Greyed {
        fn id(&self) -> &'static str {
            "test.greyed"
        }
        fn title(&self) -> &'static str {
            "test.greyed.title"
        }
        fn place(&self) -> added::Place {
            added::Place::SunriseSettings
        }
        fn rows(&self, rows: &mut Vec<added::Row>) {
            rows.push(added::Row::toggle("test.greyed.switch", true).active(false));
            rows.push(added::Row::key("test.greyed.key", "key.keyboard.z").active(false));
        }
        fn act(&self, _: usize, _: added::Act) {
            panic!("a greyed row heard an act");
        }
    }

    #[test]
    fn an_inactive_switch_and_key_are_greyed_and_never_pressed() {
        static GREYED: Greyed = Greyed;
        static GREYED_PAGES: [&dyn added::Page; 1] = [&GREYED];
        TEST_PAGES.set(Some(&GREYED_PAGES));
        let ui = OptionsUi::default();
        let rows = ui.added_rows(0);
        let Row::Buttons(switch, None) = &rows[0] else {
            panic!("the switch is one wide button");
        };
        assert!(matches!(&switch.kind, WKind::Button { active: false, .. }));
        let Row::Buttons(_, Some(change)) = &rows[1] else {
            panic!("the key has a change button");
        };
        assert!(matches!(&change.kind, WKind::Button { active: false, .. }));
        let mut ui = ui;
        assert!(ui.page_act(0, 0, false).is_empty());
        assert!(ui.page_act(0, 1, false).is_empty());
        assert_eq!(ui.selected_page_key, None);
    }

    /// A key row, recording what it hears.
    struct Binds(Mutex<Vec<String>>);
    impl added::Page for Binds {
        fn id(&self) -> &'static str {
            "test.binds"
        }
        fn title(&self) -> &'static str {
            "sunrise.extras.header.chat"
        }
        fn place(&self) -> added::Place {
            added::Place::Extras
        }
        fn rows(&self, rows: &mut Vec<added::Row>) {
            rows.push(added::Row::key("test.binds.key", "key.keyboard.r"));
        }
        fn act(&self, _: usize, act: added::Act) {
            self.0.lock().unwrap().push(format!("{act:?}"));
        }
    }

    /// A key row on the Gameplay page waits by its page and row; the next key goes to it.
    #[test]
    fn a_page_key_capture_binds_the_rows_key() {
        use crate::settings_shell::{Capture, Output};
        static BINDS: Binds = Binds(Mutex::new(Vec::new()));
        static BINDS_PAGES: [&dyn added::Page; 1] = [&BINDS];
        TEST_PAGES.set(Some(&BINDS_PAGES));
        let mut ui = OptionsUi::default();
        let mut s = Settings::default();
        ui.shell_events(&mut s, vec![Output::Bind(Capture::Page(0, 0))]);
        assert_eq!(ui.waiting(), Some(Capture::Page(0, 0)));
        assert_eq!(
            ui.bind_key(&mut s, "key.keyboard.c".into()),
            vec![Event::Changed]
        );
        assert_eq!(ui.waiting(), None);
        assert_eq!(
            *BINDS.0.lock().unwrap(),
            [format!("{:?}", added::Act::Bind("key.keyboard.c".into()))]
        );
    }

    /// Two key rows, the first of which the test can insert above the second, recording what each hears.
    struct Shifting {
        inserted: Mutex<bool>,
        greyed: Mutex<bool>,
        heard: Mutex<Vec<(usize, String)>>,
    }
    impl added::Page for Shifting {
        fn id(&self) -> &'static str {
            "test.shifting"
        }
        fn title(&self) -> &'static str {
            "sunrise.extras.header.chat"
        }
        fn place(&self) -> added::Place {
            added::Place::Extras
        }
        fn rows(&self, rows: &mut Vec<added::Row>) {
            if *self.inserted.lock().unwrap() {
                rows.push(added::Row::key("test.shifting.new", "key.keyboard.n"));
            }
            let greyed = *self.greyed.lock().unwrap();
            rows.push(added::Row::key("test.shifting.armed", "key.keyboard.a").active(!greyed));
        }
        fn act(&self, row: usize, act: added::Act) {
            self.heard.lock().unwrap().push((row, format!("{act:?}")));
        }
    }

    /// A row that moves while its key waits keeps the wait, and the key reaches it, not the row now at its old index.
    #[test]
    fn a_waiting_key_row_that_moves_still_gets_its_key() {
        use crate::settings_shell::{Capture, Output};
        static SHIFTING: Shifting = Shifting {
            inserted: Mutex::new(false),
            greyed: Mutex::new(false),
            heard: Mutex::new(Vec::new()),
        };
        static SHIFTING_PAGES: [&dyn added::Page; 1] = [&SHIFTING];
        TEST_PAGES.set(Some(&SHIFTING_PAGES));
        let mut ui = OptionsUi::default();
        let mut s = Settings::default();
        ui.shell_events(&mut s, vec![Output::Bind(Capture::Page(0, 0))]);
        *SHIFTING.inserted.lock().unwrap() = true;
        ui.refresh_added_rows();
        assert_eq!(
            ui.waiting(),
            Some(Capture::Page(0, 1)),
            "the wait follows its row"
        );
        assert_eq!(
            ui.bind_key(&mut s, "key.keyboard.c".into()),
            vec![Event::Changed]
        );
        assert_eq!(
            *SHIFTING.heard.lock().unwrap(),
            [(
                1,
                format!("{:?}", added::Act::Bind("key.keyboard.c".into()))
            )]
        );
    }

    /// A key row greyed while it waits on the Gameplay page, no registered page open, stops
    /// waiting when the next key arrives, and that key is not swallowed.
    #[test]
    fn a_waiting_key_row_greyed_off_its_own_page_stops_waiting() {
        use crate::settings_shell::{Capture, Output};
        static SHIFTING: Shifting = Shifting {
            inserted: Mutex::new(false),
            greyed: Mutex::new(false),
            heard: Mutex::new(Vec::new()),
        };
        static SHIFTING_PAGES: [&dyn added::Page; 1] = [&SHIFTING];
        TEST_PAGES.set(Some(&SHIFTING_PAGES));
        let mut ui = OptionsUi::default();
        let mut s = Settings::default();
        ui.shell_events(&mut s, vec![Output::Bind(Capture::Page(0, 0))]);
        assert_eq!(ui.selected_key, Some(PAGE_KEY));
        *SHIFTING.greyed.lock().unwrap() = true;
        let atlas = super::super::tests::atlas();
        let (handled, events) =
            ui.key_input(&mut s, &atlas, winit::keyboard::KeyCode::KeyC, None, false);
        assert!(!handled, "the key is not taken as a binding");
        assert!(events.is_empty());
        assert_eq!(
            (ui.selected_key, ui.selected_page_key, ui.waiting()),
            (None, None, None)
        );
        assert!(SHIFTING.heard.lock().unwrap().is_empty());
    }

    /// A key row whose greying the test controls, recording what it hears.
    struct Fading {
        active: Mutex<bool>,
        heard: Mutex<Vec<String>>,
    }
    impl added::Page for Fading {
        fn id(&self) -> &'static str {
            "test.fading"
        }
        fn title(&self) -> &'static str {
            "test.fading.title"
        }
        fn place(&self) -> added::Place {
            added::Place::SunriseSettings
        }
        fn rows(&self, rows: &mut Vec<added::Row>) {
            let active = *self.active.lock().unwrap();
            rows.push(added::Row::key("test.fading.key", "key.keyboard.z").active(active));
        }
        fn act(&self, _: usize, act: added::Act) {
            self.heard.lock().unwrap().push(format!("{act:?}"));
        }
    }

    #[test]
    fn a_key_row_greyed_while_it_waits_stops_waiting_and_is_never_bound() {
        static FADING: Fading = Fading {
            active: Mutex::new(true),
            heard: Mutex::new(Vec::new()),
        };
        static FADING_PAGES: [&dyn added::Page; 1] = [&FADING];
        TEST_PAGES.set(Some(&FADING_PAGES));
        let mut ui = OptionsUi::default();
        ui.stack.push(Page::Added(0));
        ui.refresh_added_rows();
        assert!(ui.page_act(0, 0, false).is_empty());
        let waiting = page_key_at(0, 0);
        assert!(waiting.is_some());
        assert_eq!(ui.selected_page_key, waiting, "the key waits");
        *FADING.active.lock().unwrap() = false;
        // A bind that lands before the page is laid out again still reaches nothing.
        assert!(ui.bind_page_key("key.keyboard.x".into()).is_empty());
        ui.selected_key = Some(PAGE_KEY);
        ui.selected_page_key = waiting;
        ui.refresh_added_rows();
        assert_eq!((ui.selected_key, ui.selected_page_key), (None, None));
        let rows = ui.added_rows(0);
        let Row::Buttons(_, Some(change)) = &rows[0] else {
            panic!("the key has a change button");
        };
        assert!(matches!(&change.kind, WKind::Button { active: false, .. }));
        assert!(
            FADING.heard.lock().unwrap().is_empty(),
            "the greyed key heard nothing"
        );
    }
}
