//! The pages Options shows on the settings shell (`settings_shell`): which shell each page
//! opens and what a shell's outputs do here.
use super::{Event, OptionsUi, Page};
use crate::{settings::Settings, settings_shell as shell};

impl OptionsUi {
    /// The open page's screen on the settings shell. This, with `shell_mut`, is all a screen
    /// needs here: drawing, clicks, the wheel, keys and typing all go through them, so no input
    /// path can miss one.
    pub(super) fn shell(&self) -> Option<&dyn shell::Hosted> {
        match self.page() {
            page if Self::sunrise_tab(page).is_some() => Some(&self.sunrise),
            page if Self::shader_page(page).is_some() => Some(&self.shader),
            Page::PackOptions => Some(&self.pack_options),
            _ => None,
        }
    }
    pub(super) fn shell_mut(&mut self) -> Option<&mut dyn shell::Hosted> {
        self.sunrise.screen.graphics.output = self.output;
        if Self::sunrise_tab(self.page()).is_some() {
            self.sunrise_packs();
        }
        match self.page() {
            page if Self::sunrise_tab(page).is_some() => Some(&mut self.sunrise),
            page if Self::shader_page(page).is_some() => Some(&mut self.shader),
            Page::PackOptions => Some(&mut self.pack_options),
            _ => None,
        }
    }
    /// The packs with Polytone options, by id with their title, for Sunrise Settings' Resource
    /// Pack Options page: the game fills `pack_configs` and `pack_infos`.
    fn sunrise_packs(&mut self) {
        let with = |c: &sunrise_polytone::pack::Configs| !c.entries().is_empty();
        let ids = self
            .pack_configs
            .iter()
            .filter(|(_, c)| with(c))
            .map(|p| p.0);
        let known = self.sunrise.screen.packs_with_options.iter().map(|p| &p.0);
        if ids.eq(known) {
            return;
        }
        let infos = &self.pack_infos;
        let title = |id: &str| {
            let info = infos.iter().find(|p| p.id == id);
            info.map_or_else(|| id.to_owned(), |p| p.title.plain())
        };
        let configs = self.pack_configs.iter().filter(|(_, c)| with(c));
        let packs = &mut self.sunrise.screen.packs_with_options;
        packs.clear();
        packs.extend(configs.map(|(id, _)| (id.clone(), title(id))));
    }
    /// Pack Options for the pack `id`, from the pack screen: its Polytone config entries.
    pub(super) fn open_pack_options(&mut self, id: &str) {
        let mut configs = sunrise_polytone::pack::Configs::default();
        if let Some(own) = self.pack_configs.get(id) {
            configs.merge(own);
        }
        // Opening a shell starts it afresh: the entries go in after.
        self.push(Page::PackOptions);
        self.pack_options.screen = crate::pack_options_ui::PackOptionsScreen::open(configs);
    }
    /// Where the open shell screen asked the focus to open.
    pub fn shell_opened_focus(&self) -> Option<[f32; 4]> {
        self.shell()?.opened_focus()
    }
    /// Clear the shell's opened focus rectangle.
    pub fn clear_shell_opened_focus(&mut self) {
        if let Some(shell) = self.shell_mut() {
            shell.clear_opened_focus();
        }
    }
    /// The window's size, for the graphics screen's rows that step an option (`Opt::cycle`, which
    /// a fullscreen resolution needs): before each input that can press one.
    pub(super) fn shell_framebuffers(&mut self) {
        self.sunrise.screen.graphics.framebuffer = self.framebuffer;
    }
    /// The binding the screen waits on: a page's key row, or a key's.
    pub(super) fn waiting(&self) -> Option<shell::Capture> {
        let page = self
            .selected_page_key
            .filter(|_| self.selected_key == Some(super::pages::PAGE_KEY))
            .and_then(super::pages::find_page_key)
            .map(|(page, row)| shell::Capture::Page(page, row));
        page.or(self
            .selected_key
            .filter(|k| *k != super::pages::PAGE_KEY)
            .map(shell::Capture::Key))
    }
    /// What a shell screen's outputs do to these options.
    pub(super) fn shell_events(
        &mut self,
        s: &mut Settings,
        outputs: Vec<shell::Output>,
    ) -> Vec<Event> {
        let mut events = Vec::new();
        for output in outputs {
            match output {
                shell::Output::Event(event) => events.push(event),
                shell::Output::Bind(shell::Capture::Key(name)) => self.selected_key = Some(name),
                shell::Output::Bind(shell::Capture::Page(page, row)) => {
                    self.selected_page_key = super::pages::page_key_at(page, row);
                    self.selected_key = self.selected_page_key.map(|_| super::pages::PAGE_KEY);
                }
                // A row of Sunrise Settings' Resource Pack Options: that pack's options.
                shell::Output::Push(Page::PackOptions)
                    if let Some(id) = self.sunrise.screen.take_opening() =>
                {
                    self.open_pack_options(&id);
                }
                shell::Output::Push(page) => {
                    if page == Page::HdrCalibration {
                        self.calibration =
                            Some(crate::hdr_calibration::Calibration::new(s, &self.output));
                    }
                    self.push(page);
                }
                shell::Output::Done => {
                    events.extend(self.back(s));
                }
            }
        }
        events
    }
    /// Where the shader screen opens for `page`, if it is one of its pages.
    pub(super) fn shader_page(page: Page) -> Option<crate::shader_ui::Tab> {
        match page {
            Page::ShaderOptions => Some(crate::shader_ui::Tab::Screen(0)),
            _ => None,
        }
    }
}
