//! The interactive title before world resources exist. Uses only the menu
//! atlas/panorama; transfers the actual screen and queued entry to Game.
use super::event_loop::EventLoopCtl;
use super::*;
use crate::game::client_side::key_codes::glfw_modifiers;
use crate::game::client_side::{
    key_focus::{self, Act},
    pack_discovery_client::{data_packs_with_icons, into_resource_pack, selection_with_icon},
};
use sunrise_client::{
    clipboard::{self, AppendSelection, SystemClipboard},
    options_ui::{Event, OptionsUi, Page},
    widgets::{Kind, Target},
    window::{GuiFrame, PointerProjection, PointerSample, PointerSpace},
};
use sunrise_gameplay_common::game::{api_values::game_rule_registry, pack_discovery::discover};
use winit::{event::KeyEvent, keyboard::ModifiersState};
#[path = "startup_menu/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;

#[derive(Default)]
pub struct StartupMenu {
    pub title: Option<Title>,
    pub options: OptionsUi,
    /// The options screen is up (also the setup's Settings, game/setup.rs).
    pub options_open: bool,
    /// The credits from Credits & Attribution, and their last frame.
    win: Option<(sunrise_client::win_screen::WinScreen, Instant)>,
    /// The touch layout editor from Controls' Touch Controls, and the layout it edits (saved in
    /// touch-layout.json on Done, which the game reads once it starts).
    touch_editor: Option<(
        sunrise_client::touch::LayoutEditor,
        sunrise_client::touch::LayoutConfig,
    )>,
    root: PathBuf,
    pub cursor: (f32, f32),
    pub pointer: PointerSample,
    window_pointer_space: std::cell::OnceCell<PointerSpace>,
    safe_area: Option<([u32; 2], sunrise_hooks::Insets)>,
    modifiers: ModifiersState,
    physical_keys: HashSet<KeyCode>,
    dragging: bool,
    margin_buttons: HashSet<MouseButton>,
    clipboard: SystemClipboard,
    selection: AppendSelection,
    /// Narrator candidate, admitted only once Game can supply a ClientHost.
    pending_narrator_toast: Option<sunrise_client::toasts::SystemToast>,
    /// The screens' narration, handed to the game with the title (which
    /// stays the screen already opened).
    narration: sunrise_client::screen_narrator::ScreenNarrator,
    narration_hover: Option<(f32, f32)>,
    /// Frames drawn, for `widgets::end_frame`.
    frames: u64,
    /// The keyboard's focus (`key_focus`: Tab, the arrows, Enter); the
    /// pointer sits on it, as in the game.
    key_focus: Option<Target>,
    /// The focused slider's arrows change its value (`canChangeValue`).
    key_slider_edit: bool,
    /// What the last click landed on, for the next Tab or arrow.
    key_origin: Option<[f32; 4]>,
    /// The focused slider being nudged and where the keyboard put its handle.
    key_nudge: Option<([f32; 4], f32)>,
    /// A click the keyboard sends is being handled.
    key_synthetic: bool,
    /// The screen the keyboard's focus is on (`key_screen`).
    key_screen: u64,
    /// The screen (`Self::key_screen`) the title's click focus belongs to:
    /// another one in front drops it, as `Gui.setScreen` drops the focus of
    /// the screen it leaves (`Screen.clearFocus`).
    focus_screen: u64,
    pub pending: Option<PendingWorldEntry>,
    pub reload_packs: bool,
    /// A committed client pack selection, independent of other reload requests.
    pub pack_selection_revision: u64,
    /// The resolved resource generation the title's language is prepared from.
    resources: sunrise_assets::resource_source::ResourceSource,
    pub perf: sunrise_client::telemetry::Session,
    pub diagnostic_frame: Option<Instant>,
}

impl StartupMenu {
    pub(in crate::game::client_side) fn new(
        options: &Options,
        pack_error: Option<&str>,
    ) -> Result<Self> {
        let pending = if let Some(address) = &options.server {
            Some(PendingWorldEntry::Server {
                address: address.clone(),
                name: options.player_name(),
                list_name: None,
                cookies: None,
                lan: false,
                realm: false,
            })
        } else if let Some(entry) = super::world_content::next_entry() {
            // Started again for a world's own mods.
            Some(entry)
        } else {
            options
                .world
                .as_ref()
                .map(|folder| PendingWorldEntry::Local {
                    folder: folder.clone(),
                    name: None,
                    seed: options.seed,
                    creative: options.creative,
                    create: None,
                })
        };
        let mut menu = Self {
            pending,
            ..Default::default()
        };
        menu.root = options.resources.clone();
        if let Some(error) = pack_error {
            menu.options.open_at(false, Page::Packs);
            menu.options.resource_error = Some(error.to_owned());
            menu.options_open = true;
        }
        Ok(menu)
    }

    /// Publishes `code` prepared from the menu's resources: the code now live, or `None` when the stack was refused and the live language stays.
    fn publish_language(&mut self, code: &str) -> Option<packs::LangCode> {
        let code: packs::LangCode = code.into();
        packs::with_language_publisher(|publisher| publisher.select(code.clone()));
        self.publish_selected_language(&code)
    }

    fn publish_selected_language(&mut self, code: &packs::LangCode) -> Option<packs::LangCode> {
        let (generation, stack) = sunrise_client::packs::prepared_language(&self.resources, code);
        match packs::with_language_publisher(|publisher| publisher.publish(code, generation, stack))
        {
            packs::Publication::Applied(published) => Some(published.code),
            _ => None,
        }
    }

    /// Publishes the picked language again from `resources`, the mods' layers included; the live code is what the caller commits to `Settings.language`.
    pub(in crate::game::client_side) fn publish_language_from(
        &mut self,
        resources: &sunrise_assets::resource_source::ResourceSource,
    ) -> Option<packs::LangCode> {
        self.resources = resources.clone();
        let code = packs::with_language_publisher(|publisher| publisher.selected());
        self.publish_selected_language(&code)
    }

    /// `resources`: what the menu bundle was read from, the packs over the game's own folder.
    pub fn set_root(
        &mut self,
        root: PathBuf,
        resources: sunrise_assets::resource_source::ResourceSource,
        settings: &Settings,
        additional_data: Arc<[Arc<sunrise_level::datapack::DataPack>]>,
        splashes: &str,
    ) {
        // Starling's skin (the button takes, the pressed label) of the packs just read.
        sunrise_client::ui::load_skin(&resources);
        self.resources = resources;
        self.publish_language(&settings.language);
        self.root = root;
        if self.title.is_none() {
            let mut title = Title::new(
                std::env::current_dir().unwrap_or_default().join("saves"),
                &self.root,
                splashes,
            );
            title.last_server = settings.file.string("lastServer");
            title.skip_multiplayer_warning = settings.file.bool("skipMultiplayerWarning");
            // The mods' parts are installed before this menu opens, so Create New World's
            // Game Rules page lists their rules from the first frame.
            title.set_rule_registry(Arc::new(game_rule_registry()));
            // Gui.addInitialScreens: the accessibility onboarding comes first. Not on Android,
            // which has no narrator, and whose players' options all still ask for it.
            if !cfg!(target_os = "android") && settings.file.bool("onboardAccessibility") {
                title.start_onboarding();
            }
            self.title = Some(title);
        }
        if let Some(title) = &mut self.title {
            title.set_additional_data_packs(additional_data);
        }
    }

    pub fn handoff(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        game: &mut crate::game::ClientGame<'_>,
    ) {
        let registry = Arc::new(game_rule_registry());
        if let Some(PendingWorldEntry::Local {
            create: Some(options),
            ..
        }) = &mut self.pending
        {
            options.rules.rebind_registry(registry.clone());
        }
        if let Some(title) = &mut self.title {
            title.set_rule_registry(registry);
        }
        game.client.gui_safe_area = self.safe_area;
        // The startup menu's title is the game's from here: its hooks fire now.
        match self.title.take() {
            Some(title) => {
                let title = title.with_user(|| game.options.player_name());
                game.show_title_with_registry(lp, title);
            }
            None if game.client.remote.is_some() => game.client.title.0 = None,
            None => {
                // Never leave a client game with neither a title screen nor a remote session.
                log::warn!(
                    "Sunrise: startup menu handoff had no title; opening a fresh title screen"
                );
                let mut title = game
                    .new_title(std::env::current_dir().unwrap_or_default().join("saves"))
                    .with_user(|| game.options.player_name());
                title.last_server = game.client.settings.file.string("lastServer");
                title.skip_multiplayer_warning =
                    game.client.settings.file.bool("skipMultiplayerWarning");
                game.show_title(lp, title);
            }
        }
        game.client.pending_entry.0 = self.pending.take();
        game.client.perf = std::mem::take(&mut self.perf);
        game.client.cursor = self.cursor;
        game.client.gui_margin_buttons = std::mem::take(&mut self.margin_buttons);
        if self.key_focus.is_none() {
            game.client.window_cursor = Some(self.pointer);
        }
        game.client.modifiers = self.modifiers;
        game.client.physical_keys = std::mem::take(&mut self.physical_keys);
        game.client.clipboard.0 = std::mem::take(&mut self.clipboard);
        game.client.text_selection = std::mem::take(&mut self.selection);
        if let Some(toast) = self.pending_narrator_toast.take() {
            game.add_system_toast(
                lp,
                Some(super::toast_manager::SystemToastId::Narrator),
                toast,
            );
        }
        game.client.narration = std::mem::take(&mut self.narration);
        // Preserve an existing resource-error screen opened by start_game.
        if self.options_open {
            let resource_error = game.client.chat_ui.options.resource_error.take();
            game.client.chat_ui.options = std::mem::take(&mut self.options);
            game.client.chat_ui.options.resource_error = game
                .client
                .chat_ui
                .options
                .resource_error
                .take()
                .or(resource_error);
            game.client.chat_ui.options.offer_catalog();
            game.set_screen(lp, Screen::Options);
            game.client.options_from_title = true;
            if self.dragging {
                game.client.physical_buttons.insert(MouseButton::Left);
                game.track_drag_button(MouseButton::Left, true);
            }
        }
        if let Some(focus) = self.key_focus.take() {
            game.key_focus_adopt(focus, self.key_slider_edit);
        }
    }

    /// After a frame is drawn: its widgets become the last frame's, and the
    /// open screen's narration reads them (`Gui.update`'s
    /// `handleDelayedNarration`). `gui` is the GUI size.
    pub(in crate::game::client_side) fn frame_drawn(&mut self, gui: (f32, f32)) {
        self.frames += 1;
        sunrise_client::widgets::end_frame(self.frames);
        // The keyboard's focus follows its widget, or starts again on a new
        // screen.
        if let Some(focus) = self.key_focus {
            let targets = key_focus::keyboard_targets(
                key_focus::on_screen(key_focus::drawn_targets(), gui),
                false,
            );
            let screen = self.key_screen();
            self.key_focus = if screen == self.key_screen {
                key_focus::follow(focus, &targets)
            } else {
                // Screen.setInitialFocus: a forward Tab from nothing.
                self.key_screen = screen;
                key_focus::tab_step(&targets, None, true).map(|i| targets[i])
            };
            if let Some(now) = self.key_focus
                && now.rect != focus.rect
            {
                self.cursor = now.center();
                self.key_nudge = None;
            }
        }
        let cursor = if self.key_focus.is_some() {
            self.cursor
        } else {
            self.narration_hover.unwrap_or(self.cursor)
        };
        self.narration
            .frame(gui, cursor, self.key_focus.map(|t| t.rect));
    }

    /// Which screen is open, as far as the keyboard's focus cares.
    fn key_screen(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (self.options_open, self.win.is_some()).hash(&mut hasher);
        std::mem::discriminant(&self.options.page()).hash(&mut hasher);
        self.title.as_ref().map(Title::screen_key).hash(&mut hasher);
        hasher.finish()
    }

    /// The keyboard lets go of the focus (the real mouse is used): it stays
    /// where the next Tab or arrow goes on from. Whether it had it.
    fn key_focus_release(&mut self) -> bool {
        let Some(focus) = self.key_focus.take() else {
            return false;
        };
        self.key_origin = Some(focus.rect);
        self.key_nudge = None;
        true
    }

    pub fn queue_entry(&mut self, action: Action, player_name: String) {
        let entry = match action {
            Action::Play { folder } => PendingWorldEntry::Local {
                folder,
                name: None,
                seed: None,
                creative: false,
                create: None,
            },
            Action::Create {
                folder,
                name,
                seed,
                creative,
                options,
            } => PendingWorldEntry::Local {
                folder,
                name: Some(name),
                seed,
                creative,
                create: Some(Box::new(options)),
            },
            Action::Connect {
                address,
                name,
                lan,
                realm,
            } => PendingWorldEntry::Server {
                address,
                name: player_name,
                list_name: name,
                cookies: None,
                lan,
                realm,
            },
            _ => return,
        };
        self.pending = Some(entry);
        self.perf.world_opening();
    }

    fn shortcut(&mut self, event: &KeyEvent) -> Option<clipboard::EditShortcut> {
        let edit = if cfg!(target_os = "macos") {
            self.modifiers.super_key()
        } else {
            self.modifiers.control_key()
        };
        clipboard::edit_shortcut(
            clipboard::shortcut_letter(&event.logical_key, event.physical_key),
            edit,
            self.modifiers.shift_key(),
            self.modifiers.alt_key(),
        )
    }

    /// `Screen.keyPressed` on the title screens: the action a key starts (Enter confirms, see `confirm_key` in title.rs).
    fn title_key(&mut self, event: &KeyEvent, viewport: (f32, f32)) -> Action {
        let shortcut = self.shortcut(event);
        let Some(title) = &mut self.title else {
            return Action::None;
        };
        if let Some(shortcut) = shortcut {
            if title.has_caret_field() {
                title.field_shortcut(shortcut, &mut self.clipboard);
            } else if let Some((id, value, max)) = title.focused_field()
                && self
                    .selection
                    .apply(id, value, shortcut, &mut self.clipboard, |v, t| {
                        clipboard::append_limited(v, t, max)
                    })
            {
                title.search_changed();
            }
            return Action::None;
        }
        // `TabNavigationBar.keyPressed` comes before the open tab's own
        // widgets: Ctrl plus a digit or Tab picks a tab instead of reaching
        // them.
        let ctrl = if cfg!(target_os = "macos") {
            self.modifiers.super_key()
        } else {
            self.modifiers.control_key()
        };
        if let PhysicalKey::Code(key) = event.physical_key
            && title
                .tab_bar_key(key, ctrl, self.modifiers.shift_key())
                .is_some()
        {
            return Action::None;
        }
        match event.physical_key {
            PhysicalKey::Code(KeyCode::Escape) => title.escape(),
            PhysicalKey::Code(KeyCode::F5) => title.refresh_servers(),
            PhysicalKey::Code(key) if title.page_missing_mods(key, viewport) => {}
            PhysicalKey::Code(KeyCode::Tab) => {
                title.tab_dir(self.modifiers.shift_key(), viewport);
            }
            PhysicalKey::Code(KeyCode::Enter | KeyCode::NumpadEnter) => {
                return title.confirm_key_size(viewport).0;
            }
            PhysicalKey::Code(KeyCode::Space)
                if !title.has_caret_field()
                    && (title.list_focused() || title.focused_button.is_some()) =>
            {
                return title.confirm_key_size(viewport).0;
            }
            PhysicalKey::Code(
                key @ (KeyCode::Backspace
                | KeyCode::Delete
                | KeyCode::ArrowLeft
                | KeyCode::ArrowRight
                | KeyCode::Home
                | KeyCode::End),
            ) if title.has_caret_field() => {
                title.field_key(
                    key,
                    self.modifiers.control_key(),
                    self.modifiers.shift_key(),
                );
            }
            PhysicalKey::Code(
                key @ (KeyCode::ArrowLeft
                | KeyCode::ArrowRight
                | KeyCode::ArrowUp
                | KeyCode::ArrowDown),
            ) => {
                title.arrow_key(key, viewport, self.modifiers.shift_key());
            }
            _ => {
                let cleared = !title.has_caret_field()
                    && title
                        .focused_field()
                        .is_some_and(|(id, value, _)| self.selection.take(id, value));
                if cleared {
                    title.search_changed();
                }
                if event.physical_key == PhysicalKey::Code(KeyCode::Backspace) {
                    if !cleared {
                        title.backspace();
                    }
                } else if let Some(text) = &event.text {
                    title.type_text(text);
                }
            }
        }
        Action::None
    }
}

/// A panic's message: its `&str` or `String` payload.
fn panic_text(payload: &(dyn std::any::Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("Box<dyn Any>")
}

/// Each generation has its own channel and progress. Pack changes wait for the
/// old tail before starting another generation, including cache/global writes.
pub(in crate::game::client_side) fn spawn_loader(
    options: &Options,
    settings: &Settings,
    pack_selection_revision: u64,
    load_role: mods::LoadRole,
    vanilla_root: &std::path::Path,
    started: Instant,
    progress: &Progress,
    max_atlas_size: &Arc<AtomicU32>,
) -> Result<(Receiver<LoaderMsg>, JoinHandle<()>)> {
    #[cfg(target_os = "android")]
    crate::diagnostics::checkpoint("resource_loading", || serde_json::json!({}));
    let (sender, receiver) = std::sync::mpsc::channel();
    let settings = settings.clone();
    let vanilla_root = vanilla_root.to_path_buf();
    let mut mod_sources = options.mods.clone();
    mod_sources.capture_code_switches(&settings.mods.disabled);
    // Starling: a content build takes a while (about 40 s on a phone for Create), and a mod's
    // assets may come from Modrinth first: the menu bundle goes ahead at the first word of it, so
    // the loading screen can say what it waits for.
    {
        let progress = progress.clone();
        let sender = sender.clone();
        let vanilla = vanilla_root.clone();
        let atlas_limit = max_atlas_size.clone();
        let menu_sent = std::sync::atomic::AtomicBool::new(false);
        mod_sources.note = Some(std::sync::Arc::new(move |line: Option<String>| {
            let first =
                line.is_some() && !menu_sent.swap(true, std::sync::atomic::Ordering::Relaxed);
            progress.note(line);
            if first {
                let source =
                    sunrise_assets::resource_source::ResourceSource::directory(vanilla.clone());
                let limit = atlas_limit.load(std::sync::atomic::Ordering::Relaxed);
                if let Ok(ui) = UiResources::load_with_limit(&source, &vanilla, limit) {
                    let _ = sender.send(LoaderMsg::Ui(ui, vanilla.clone(), source));
                }
            }
        }));
    }
    let world = launch_world(options).map(str::to_owned);
    let progress = progress.clone();
    let max_atlas_size = max_atlas_size.clone();
    let handle = std::thread::Builder::new()
        .stack_size(sunrise_threads::GAME_THREAD_STACK_BYTES)
        .name("resource-loader".into())
        .spawn(move || {
            let result =
                packs::startup_root(&vanilla_root, &settings.resource_packs, &[], &mod_sources)
                    .and_then(|roots| {
                        load_resources_for_mods_with_limit(
                            roots,
                            data_packs_with_icons(&mod_sources),
                            world.as_deref(),
                            &vanilla_root,
                            &settings,
                            started,
                            true,
                            load_role,
                            &progress,
                            &max_atlas_size,
                            &mut |gui, root, source| {
                                let _ = sender.send(LoaderMsg::Ui(
                                    gui,
                                    root.to_path_buf(),
                                    source.clone(),
                                ));
                            },
                            &mut || {
                                // The menu owns live settings; do not save the worker's snapshot.
                                let (ack, wait) = std::sync::mpsc::channel();
                                sender
                                    .send(LoaderMsg::ClearPackSelection {
                                        revision: pack_selection_revision,
                                        ack,
                                    })
                                    .map_err(|_| "loading screen closed during pack recovery")?;
                                wait.recv()?;
                                Ok(())
                            },
                            &mod_sources,
                        )
                    });
            progress.note(None);
            let _ = sender.send(LoaderMsg::done(result));
        })?;
    Ok((receiver, handle))
}

impl Loading {
    pub fn poll_menu_resources(&mut self) -> Result<()> {
        // Once `Done` arrived the generation is over: the caller may have taken
        // its result, and the finished loader's channel is closed.
        if self.loaded.is_none() && !self.delivered {
            loop {
                match self.receiver.try_recv() {
                    Ok(LoaderMsg::Ui(gui, root, source)) => self.set_ui(gui, root, source),
                    Ok(LoaderMsg::ClearPackSelection { revision, ack }) => {
                        if revision == self.menu.pack_selection_revision {
                            packs::clear_selection(&mut self.settings);
                            self.menu.options.set_resource_pack_selection(&[]);
                        }
                        // Let even a superseded worker finish so the queued load can start.
                        let _ = ack.send(());
                    }
                    Ok(LoaderMsg::Done(result)) => {
                        self.loaded = Some(result);
                        self.delivered = true;
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        // The loader sends `Done` before it returns: it panicked.
                        let reason = match self.handle.take().map(JoinHandle::join) {
                            Some(Err(payload)) => panic_text(payload.as_ref()).to_owned(),
                            Some(Ok(())) => "it returned without a result".into(),
                            None => "no loader thread was running".into(),
                        };
                        return Err(
                            format!("resource loader stopped before finishing: {reason}").into(),
                        );
                    }
                }
            }
        }
        self.restart_menu_resources()
    }
    pub fn apply_menu_settings(&mut self) {
        if let Some(renderer) = &mut self.renderer {
            renderer.gamma = self.settings.gamma as f32;
            renderer.set_present_mode(self.settings.vsync, self.settings.sunrise.present_mode);
        }

        super::narrator::sync(&self.settings);
        if let Some(gui) = &mut self.gui {
            gui.atlas.font.uniform = self.settings.force_unicode;
            gui.atlas.font.japanese = self.settings.japanese_glyphs;
        }
        if let Some(window) = self.window.clone() {
            let monitor = window
                .current_monitor()
                .or_else(|| window.primary_monitor());
            if let Some(modes) = self
                .video_modes
                .refresh(monitor, sunrise_client::window::monitor_video_modes)
            {
                self.settings.video_modes = modes;
            }
            let preferred = self
                .settings
                .file
                .fullscreen_resolution
                .as_deref()
                .and_then(sunrise_client::window::VideoMode::read);
            self.fullscreen.apply(
                &window,
                self.settings.fullscreen,
                self.settings.file.bool("exclusiveFullscreen"),
                preferred,
                false,
            );
        }
        self.update_menu_cursor();
    }

    pub fn menu_pointer_projection(&self) -> PointerProjection {
        let frame = self.gui_frame();
        PointerProjection::new(frame.with_pointer_space(self.menu_pointer_space(frame.target)))
    }

    #[inline(always)]
    pub fn gui_frame(&self) -> GuiFrame {
        self.gui_frame_for(self.menu_size())
    }

    #[inline(always)]
    pub fn gui_frame_for(&self, size: [u32; 2]) -> GuiFrame {
        let insets = self
            .menu
            .safe_area
            .filter(|(target, _)| *target == size)
            .map(|(_, insets)| insets);
        self.settings.gui_frame_with_insets(size, insets)
    }

    #[inline(always)]
    pub(in crate::game::client_side) fn begin_menu_gui_frame(
        &mut self,
        size: [u32; 2],
    ) -> GuiFrame {
        let safe_area = sunrise_hooks::engine::safe_area(size).map(|insets| (size, insets));
        let changed = self.menu.safe_area != safe_area;
        self.menu.safe_area = safe_area;
        let frame = self.gui_frame_for(size);
        if self.menu.key_focus.is_none() && changed {
            self.update_menu_cursor();
        }
        frame
    }

    #[cfg(any(test, feature = "test-support"))]
    #[inline(always)]
    pub fn test_set_menu_safe_area(&mut self, target: [u32; 2], insets: sunrise_hooks::Insets) {
        self.menu.safe_area = Some((target, insets));
    }

    #[inline(always)]
    fn menu_pointer_space(&self, size: [u32; 2]) -> PointerSpace {
        self.window.as_deref().map_or_else(
            || PointerSpace::new(size, 1.0),
            |window| {
                *self
                    .menu
                    .window_pointer_space
                    .get_or_init(|| PointerSpace::from_window(window))
            },
        )
    }

    fn projected_menu_pointer(&self) -> sunrise_client::window::GuiPointer {
        self.menu_pointer_projection()
            .project_pointer(self.menu.pointer)
    }

    fn update_menu_cursor(&mut self) {
        self.menu.cursor = self.projected_menu_pointer().subpixel();
    }

    pub fn menu_size(&self) -> [u32; 2] {
        self.renderer
            .as_ref()
            .map_or([1280, 720], |r| [r.config.width, r.config.height])
    }

    fn save_menu_address(&mut self) {
        if self.menu.title.as_ref().is_some_and(|title| {
            title.last_server != self.settings.file.string("lastServer")
                || title.skip_multiplayer_warning
                    != self.settings.file.bool("skipMultiplayerWarning")
        }) {
            self.save_menu_settings();
        }
    }

    fn save_menu_settings(&mut self) {
        if let Some(title) = &self.menu.title {
            self.settings.file.set(
                "lastServer",
                sunrise_client::options_file::V::Str(title.last_server.clone()),
            );
            self.settings.file.set(
                "skipMultiplayerWarning",
                sunrise_client::options_file::V::Bool(title.skip_multiplayer_warning),
            );
        }
        self.settings
            .save(&sunrise_gameplay_common::game::options_path());
    }

    pub fn open_menu_options(&mut self, page: Page) {
        self.menu.options.open_at(false, page);
        self.menu.options.languages = sunrise_game_data::lang::available(&[
            &sunrise_assets::resource_source::ResourceSource::directory(self.menu.root.clone()),
        ]);
        let additional = self.options.as_ref().map_or_else(Vec::new, |options| {
            discover(mod_api::PackType::ClientResources, &options.mods)
                .into_iter()
                .map(into_resource_pack)
                .collect()
        });
        self.menu.options.pack_infos = packs::pack_infos(&self.vanilla_root, &[], &additional);
        self.menu
            .options
            .set_resource_pack_selection(&self.settings.resource_packs);
        self.menu.options_open = true;
    }

    pub fn menu_option_events(&mut self, events: Vec<Event>) {
        for event in events {
            match event {
                Event::DiagnosticsExport => super::diagnostics::export_diagnostics(),
                Event::DiagnosticsOpen => super::diagnostics::open_diagnostics(),
                Event::DiagnosticsRecord => {
                    if crate::performance::active() {
                        crate::performance::stop();
                    } else if let Err(error) = crate::performance::start(
                        &sunrise_client::logging::private_home(),
                        serde_json::json!({"phase":"setup"}),
                    ) {
                        log::warn!("Cannot start performance recording: {error}");
                    }
                }
                Event::DiagnosticsGpu => crate::performance::configure_gpu_profile(
                    !crate::performance::gpu_profile(),
                    &sunrise_client::logging::private_home(),
                ),
                // No world debug list exists before Game construction, nor a renderer to test.
                Event::DebugEntriesChanged | Event::PerfLab(_) | Event::Calibrate(_) => {}
                Event::Changed => {
                    self.save_menu_settings();
                    // Starling: the touch options (vibration, ...) live in sunrise-touch.json,
                    // which options.txt's save leaves alone; the game loads them from there.
                    #[cfg(target_os = "android")]
                    if let Err(e) = self.settings.touch.save() {
                        log::warn!("Controls settings: {e}");
                    }
                    self.settings.keys.sync_action_bindings();
                    self.apply_menu_settings();
                }
                Event::SliderDrag => {
                    self.apply_menu_settings();
                }
                Event::Close if self.menu.options.resource_error.is_some() => {}
                Event::Close => {
                    self.menu.options_open = false;
                    self.menu.dragging = false;
                    self.save_menu_settings();
                }
                Event::Language(code) => {
                    if let Some(live) = self.menu.publish_language(&code) {
                        self.settings.language = live.to_string();
                        self.menu.options.layout_changed();
                        self.save_menu_settings();
                    }
                }
                Event::Packs(_) => {
                    self.menu.pack_selection_revision =
                        self.menu.pack_selection_revision.wrapping_add(1);
                    self.save_menu_settings();
                    self.menu.reload_packs = true;
                }
                Event::ReloadTextures => {
                    self.save_menu_settings();
                    self.menu.reload_packs = true;
                }
                Event::PackOptions { entries, chosen } => {
                    packs::save_pack_options(&entries, chosen);
                    self.menu.options.pack_configs = packs::pack_configs(&self.vanilla_root);
                    self.menu.reload_packs = true;
                }
                Event::OpenPackFolder => {
                    let dir = packs::packs_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    packs::open_folder(&dir);
                }
                Event::ImportPacks(paths) => {
                    let additional = self.options.as_ref().map_or_else(Vec::new, |options| {
                        discover(mod_api::PackType::ClientResources, &options.mods)
                            .into_iter()
                            .map(into_resource_pack)
                            .collect()
                    });
                    packs::import_resource_packs(
                        &mut self.menu.options,
                        &self.vanilla_root,
                        &[],
                        &paths,
                        &additional,
                    );
                }
                Event::DataPacks(ids) => {
                    let resources = self.vanilla_root.clone();
                    if let Some(title) = &mut self.menu.title {
                        title.offer_data_packs(&resources, ids);
                    }
                }
                Event::OpenDataPackFolder(dir) => {
                    let _ = std::fs::create_dir_all(&dir);
                    packs::open_folder(&dir);
                }
                Event::OpenModFolder => {
                    let dir = sunrise_gameplay_common::game::game_dir()
                        .join(sunrise_mod_package::mod_list::DIR);
                    let _ = std::fs::create_dir_all(&dir);
                    packs::open_folder(&dir);
                }
                Event::ButtonClick => {
                    if let Some(audio) = &mut self.audio {
                        audio.play_button_click();
                    }
                }
                Event::TouchLayout => self.open_menu_touch_editor(),
                // The startup menu has no screen stack for ConfirmLinkScreen; the link opens
                // directly, as the menu's other links do.
                Event::OpenLink(url) => packs::open_uri(&url),
                Event::CopyText(text) => {
                    use sunrise_client::clipboard::Clipboard;
                    self.menu.clipboard.set(&text);
                }
                Event::ListShaderPacks => {
                    let (key, _) = sunrise_client::shader_pack_list::resolve(
                        &crate::game::ClientGame::shader_packs_dir(),
                        &self.settings.sunrise.shader_pack,
                    );
                    if key != self.settings.sunrise.shader_pack {
                        self.settings.sunrise.shader_pack = key;
                        self.save_menu_settings();
                    }
                    self.settings.shader_packs = sunrise_client::shader_pack_list::scan(
                        &crate::game::ClientGame::shader_packs_dir(),
                    );
                }
                // Before the game starts the mods are listed as it starts (`start_mods`).
                Event::ListMods => {}
                Event::ShaderPack => self.save_menu_settings(),
                Event::OpenCustomButtons => {
                    self.settings.custom_buttons = super::touch::saved_custom_buttons();
                }
                Event::CustomButtons => {
                    super::touch::save_custom_buttons(self.settings.custom_buttons.clone());
                }
                Event::CustomImage(id, pixels) => {
                    if let Err(e) = sunrise_client::own_buttons::save(id, &pixels) {
                        log::warn!("Sunrise: the button image was not saved: {e}");
                    }
                    super::touch::save_custom_buttons(self.settings.custom_buttons.clone());
                }
                // The canvas takes the picture from the inbox itself (`menu_button_image`).
                Event::ImportButtonImage(_) => {
                    sunrise_client::platform::pick_file();
                }
                Event::OpenShaderOptions => {
                    if let Some((name, profile)) = self.settings.sunrise.shader_choice() {
                        let macros =
                            super::shader_packs::shader_options_macros(self.renderer.as_ref());
                        self.settings.shader_options = super::shader_packs::read_shader_options(
                            &name,
                            &profile,
                            &self.settings.language,
                            &macros,
                            self.settings.sunrise.iris_compat_of(&name),
                        );
                    }
                }
                Event::ShaderOptions => {
                    if let Some(options) = self.settings.shader_options.take() {
                        super::shader_packs::write_shader_options(&options);
                    }
                }
                Event::NativePackOptions(i) => {
                    if let Some(pack) = self.settings.shader_packs.get(i) {
                        pack.save_values(&crate::game::ClientGame::shader_packs_dir());
                    }
                }
                Event::OpenShaderPackFolder => {
                    let dir = crate::game::ClientGame::shader_packs_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    packs::open_folder(&dir);
                }
                Event::ImportGpuDriver => {
                    sunrise_client::platform::pick_file();
                }
                Event::RestartGame => {
                    #[cfg(target_os = "android")]
                    crate::android::restart_app();
                }
                Event::Credits => {
                    if let Some(gui) = &self.gui {
                        let name = self.options.as_ref().map_or_else(
                            || sunrise_sim::offline_name::generate(0),
                            Options::player_name,
                        );
                        let screen = sunrise_client::win_screen::WinScreen::new(
                            false,
                            &sunrise_assets::resource_source::ResourceSource::directory(
                                self.menu.root.clone(),
                            ),
                            &name,
                            &gui.atlas.font,
                        );
                        self.menu.win = Some((screen, Instant::now()));
                    }
                }
                Event::Narrator => self.menu_narrator_status_changed(),
                // The startup menu has no screen stack for ConfirmLinkScreen;
                // the link opens directly, as the menu's other links do.
                Event::AccessibilityHelp => {
                    super::packs::open_uri(super::options::ACCESSIBILITY_HELP_LINK)
                }
                // Mods' settings pages and config screens open only in a running game.
                Event::NativeSettings(_)
                | Event::NativeSetting(..)
                | Event::ModConfigScreen(_)
                | Event::OpenCatalog(_)
                | Event::NativeGame(_) => {}
                // Saved by `Changed`; the game reads the native mods' set as it starts.
                Event::ModToggled(_) => {}
                // Options.createSoundSliderOptionInstance: the preview plays without a level,
                // once the menu's sound output is up.
                Event::Volume(source, volume) => {
                    if let Some(audio) = &mut self.audio {
                        audio.preview(source, volume);
                    }
                }
                // The startup menu runs before the game opens a control socket, and has no music
                // tracks to list or play.
                Event::CopyAgentDetails
                | Event::ToggleRecording
                | Event::ExportRepro
                | Event::ListMusicTracks
                | Event::PlayMusicTrack(..) => {}
            }
        }
    }

    fn menu_narrator_status_changed(&mut self) {
        if let Some(toast) = super::narrator::update_status(
            self.settings.narrator(),
            self.menu.pending_narrator_toast.as_mut(),
        ) {
            self.menu.pending_narrator_toast = Some(toast);
        }
    }

    /// `Game::narrator_hotkey` on the startup menu's screens.
    fn menu_narrator_hotkey(&mut self, event: &KeyEvent) {
        let letter = clipboard::shortcut_letter(&event.logical_key, event.physical_key);
        if letter != Some('b') {
            return;
        }
        let menu = &mut self.menu;
        let control_with_quirk = if cfg!(target_os = "macos") {
            menu.modifiers.super_key()
        } else {
            menu.modifiers.control_key()
        };
        let edit_box_focused = if menu.options_open {
            menu.options.typing()
        } else if menu.win.is_some() || menu.pending.is_some() {
            false
        } else {
            menu.title
                .as_mut()
                .is_some_and(|t| t.has_caret_field() || t.focused_field().is_some())
        };
        let hotkey = super::narrator::is_hotkey(
            event.state == ElementState::Pressed,
            control_with_quirk,
            letter,
            edit_box_focused,
            sunrise_narrator::is_active(),
            self.settings.file.bool("narratorHotkey"),
        );
        if !hotkey {
            return;
        }
        let was_disabled = super::narrator::cycle_status(&mut self.settings);
        self.menu.options.layout_changed();
        self.menu_narrator_status_changed();
        self.save_menu_settings();
        self.menu
            .narration
            .status_changed(was_disabled, sunrise_narrator::screen::Trigger::Keyboard);
    }

    fn menu_options_click(&mut self, drag: bool, right: bool) {
        self.menu_options_click_in(self.gui_frame(), self.menu.cursor, drag, right)
    }

    #[inline(always)]
    fn menu_options_click_in(
        &mut self,
        frame: GuiFrame,
        cursor: (f32, f32),
        drag: bool,
        right: bool,
    ) {
        let Some(gui) = &self.gui else { return };
        self.menu.options.shift = self.menu.modifiers.shift_key();
        let events = self.menu.options.click(
            &mut self.settings,
            &gui.atlas,
            cursor.0,
            cursor.1,
            frame.size(),
            frame.target.map(|axis| axis as i32),
            drag,
            right,
        );
        self.menu_option_events(events);
    }

    /// The Realms screen's join, once its address came back: queued like a click on a server.
    pub(in crate::game::client_side) fn poll_menu_realms(&mut self, event_loop: &dyn EventLoopCtl) {
        if let Some(action) = self
            .menu
            .title
            .as_mut()
            .and_then(Title::take_connect_request)
        {
            self.menu_action(event_loop, action);
        }
    }

    /// The title's installed-package count: the buttons crates add to the title screen
    /// (`sunrise_hooks::title`) show by it, with the same eligibility the game's own title
    /// screen uses. Before the menu draws or takes input.
    fn sync_title_mods(&mut self) {
        if let Some(title) = &mut self.menu.title {
            title.mods = self.settings.mods.title_count();
        }
    }

    fn menu_action(&mut self, event_loop: &dyn EventLoopCtl, action: Action) {
        match action {
            Action::Quit => event_loop.exit(),
            Action::Launcher => {
                #[cfg(target_os = "android")]
                crate::ha_launcher::back_to_launcher();
                event_loop.exit();
            }
            Action::Options => self.open_menu_options(Page::Main),
            Action::Accessibility => self.open_menu_options(Page::Accessibility),
            Action::Language => self.open_menu_options(Page::Language),
            Action::Sounds => self.open_menu_options(Page::Sound),
            Action::Credits => self.open_menu_options(Page::Credits),
            Action::Mods => {
                list_menu_mods(&mut self.settings.mods);
                self.open_menu_options(Page::Mods);
            }
            Action::OpenUri(uri) => super::packs::open_uri(&uri),
            Action::CopyText(text) => {
                use sunrise_client::clipboard::Clipboard;
                self.menu.clipboard.set(&text);
            }
            Action::DataPacks { dir, selected } => {
                let resources = self.vanilla_root.clone();
                let additional = self.options.as_ref().map_or_else(Vec::new, |options| {
                    discover(mod_api::PackType::ServerData, &options.mods)
                        .into_iter()
                        .filter_map(|pack| selection_with_icon(&pack.meta))
                        .collect()
                });
                self.menu
                    .options
                    .open_data_packs(dir, selected, resources, additional);
                self.menu.options_open = true;
            }
            action => {
                let name = self
                    .options
                    .as_ref()
                    .map_or_else(|| "Player".into(), |o| o.player_name());
                self.menu.queue_entry(action, name);
            }
        }
        self.save_menu_address();
    }

    /// The real mouse before the screen takes it: a move, a press or a
    /// scroll hands the pointer back from the keyboard (a press or a scroll
    /// where the mouse left it), and a left press focuses what it lands on.
    fn menu_key_focus_mouse(&mut self, event: &WindowEvent) {
        match event {
            WindowEvent::CursorMoved { .. } => {
                self.menu.key_focus_release();
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if self.menu.key_focus_release() {
                    self.update_menu_cursor();
                }
                if *state == ElementState::Pressed && *button == MouseButton::Left {
                    let (cx, cy) = self.menu.cursor;
                    self.menu.key_origin = self
                        .menu_key_targets()
                        .into_iter()
                        .find(|t| {
                            let [x, y, w, h] = t.rect;
                            cx >= x && cy >= y && cx < x + w && cy < y + h
                        })
                        .map(|t| t.rect);
                }
            }
            WindowEvent::MouseWheel { .. } if self.menu.key_focus_release() => {
                self.update_menu_cursor();
            }
            _ => {}
        }
    }

    /// What the keyboard can focus on the screen last drawn.
    fn menu_key_targets(&self) -> Vec<Target> {
        let frame = self.gui_frame();
        key_focus::keyboard_targets(
            key_focus::on_screen(key_focus::drawn_targets(), frame.size()),
            false,
        )
    }

    /// `Screen.keyPressed`'s focus navigation on the title shown while
    /// resources load, as `Game::key_focus_key` does it in the game (the
    /// pointer sits on the focus; a step past a list's visible rows doesn't
    /// scroll it here). Whether the key was used.
    fn menu_key_focus(&mut self, event_loop: &dyn EventLoopCtl, key: KeyCode) -> bool {
        // This safety prompt owns its default and spatial navigation in Title.
        if !self.menu.options_open
            && self
                .menu
                .title
                .as_ref()
                .is_some_and(|t| matches!(t.mode, sunrise_client::title::Mode::MissingMods { .. }))
        {
            return false;
        }
        let Some(nav) = key_focus::nav_of(key, self.menu.modifiers.shift_key()) else {
            return false;
        };
        let options = &self.menu.options;
        if self.gui.is_none()
            || self.menu.pending.is_some()
            || self.menu.win.is_some()
            || (self.menu.options_open && options.selected_key.is_some())
        {
            return false;
        }
        let targets = self.menu_key_targets();
        if targets.is_empty() {
            return false;
        }
        let find = |rect: [f32; 4]| {
            targets
                .iter()
                .find(|t| t.rect.iter().zip(rect).all(|(a, b)| (a - b).abs() < 0.5))
                .copied()
        };
        let mut slider_edit = self.menu.key_slider_edit;
        let mut focus = self.menu.key_focus.and_then(|f| find(f.rect));
        if focus.is_none()
            && let Some(clicked) = self.menu.key_origin.and_then(find)
        {
            focus = Some(clicked);
            slider_edit = true;
        }
        let (typing, rows_take_enter) = if self.menu.options_open {
            (self.menu.options.typing(), false)
        } else if let Some(title) = &mut self.menu.title {
            (
                title.has_caret_field() || title.focused_field().is_some(),
                title.list_focused(),
            )
        } else {
            (false, false)
        };
        let frame = self.gui_frame();
        let ctx = key_focus::Context {
            slider_edit,
            typing,
            rows_take_enter,
            gui: frame.size(),
        };
        let act = key_focus::act(nav, focus, &targets, ctx);
        if act == Act::Pass {
            return false;
        }
        if self.menu.key_focus.is_none() {
            self.menu.key_screen = self.menu.key_screen();
        }
        self.menu.key_origin = None;
        self.menu.key_focus = focus;
        self.menu.key_slider_edit = slider_edit;
        match (act, focus) {
            (Act::Focus(i), _) => {
                self.menu_key_focus_on(event_loop, targets[i]);
                self.menu.key_slider_edit = key_focus::slider_edit_on_focus(nav);
            }
            (Act::Step(dir), Some(focus)) => {
                let rects: Vec<[f32; 4]> = targets.iter().map(|t| t.rect).collect();
                if let Some(i) = sunrise_client::focus_nav::focus_step_rect(focus.rect, dir, &rects)
                {
                    self.menu_key_focus_on(event_loop, targets[i]);
                }
            }
            (Act::Press, Some(focus)) => self.menu_key_click(event_loop, focus.center()),
            (Act::ToggleSlider, _) => self.menu.key_slider_edit = !slider_edit,
            (
                Act::Nudge(sign),
                Some(
                    focus @ Target {
                        kind: Kind::Slider { value, track },
                        ..
                    },
                ),
            ) => {
                let from = match self.menu.key_nudge {
                    Some((rect, x)) if rect == focus.rect => x,
                    _ => sunrise_client::focus_nav::slider_x(track, value),
                };
                let x = (from + sign).clamp(track[0], track[0] + track[1]);
                self.menu.key_nudge = Some((focus.rect, x));
                self.menu_key_click(event_loop, (x, focus.center().1));
            }
            _ => {}
        }
        if let Some(Target {
            kind: Kind::Slider { .. },
            ..
        }) = self.menu.key_focus
        {
            use sunrise_client::screen_narrator::InputType;
            self.menu.narration.set_input(if self.menu.key_slider_edit {
                InputType::KeyboardTab
            } else {
                InputType::KeyboardArrow
            });
        }
        true
    }

    /// The keyboard's focus lands on `target`, the pointer with it (see
    /// `Game::key_focus_landed`).
    fn menu_key_focus_on(&mut self, event_loop: &dyn EventLoopCtl, target: Target) {
        let left = self.menu.key_focus.replace(target);
        self.menu.key_nudge = None;
        self.menu.key_slider_edit = false;
        self.menu.cursor = target.center();
        if left.is_some_and(|l| l.rect == target.rect) {
            return;
        }
        if left.is_some_and(|l| l.kind == Kind::Field)
            && target.kind != Kind::Field
            && !self.menu.options_open
            && let Some(title) = &mut self.menu.title
        {
            title.blur_field();
        }
        match target.kind {
            Kind::Field => self.menu_key_click(event_loop, key_focus::field_click(target.rect)),
            Kind::Row if !self.menu.options_open => {
                let frame = self.gui_frame();
                if let Some(title) = &mut self.menu.title {
                    title.focus_world_row(target.center(), frame.size());
                }
            }
            _ => {}
        }
    }

    /// A left click at `at` (GUI pixels), the pointer staying there.
    fn menu_key_click(&mut self, event_loop: &dyn EventLoopCtl, at: (f32, f32)) {
        self.menu.cursor = at;
        let was = std::mem::replace(&mut self.menu.key_synthetic, true);
        for state in [ElementState::Pressed, ElementState::Released] {
            let click = WindowEvent::MouseInput {
                device_id: DeviceId::dummy(),
                state,
                button: MouseButton::Left,
            };
            if let Err(e) = self.menu_event(event_loop, click) {
                log::warn!("Sunrise: keyboard focus click: {e}");
            }
        }
        self.menu.key_synthetic = was;
    }

    pub fn menu_event(&mut self, event_loop: &dyn EventLoopCtl, event: WindowEvent) -> Result<()> {
        // The buttons crates add to the title screen show by what is installed now
        // (`sunrise_hooks::title`), as on the game's own title screen.
        self.sync_title_mods();
        if let WindowEvent::KeyboardInput { event, .. } = &event
            && let PhysicalKey::Code(key) = event.physical_key
        {
            if event.state == ElementState::Pressed {
                self.menu.physical_keys.insert(key);
            } else {
                self.menu.physical_keys.remove(&key);
            }
            // Android's winit sends no ModifiersChanged: the held keys make them, as in Game.
            #[cfg(target_os = "android")]
            {
                self.menu.modifiers =
                    sunrise_client::input_mode::held_modifiers(&self.menu.physical_keys);
            }
        }
        if let WindowEvent::KeyboardInput { event, .. } = &event {
            self.menu_narrator_hotkey(event);
        }
        let synthetic = self.menu.key_synthetic;
        let movement = if let WindowEvent::CursorMoved { position, .. } = &event
            && self.gui.is_some()
            && self.menu.pending.is_none()
        {
            let frame = self.gui_frame();
            let projection = PointerProjection::new(
                frame.with_pointer_space(self.menu_pointer_space(frame.target)),
            );
            self.menu.pointer = projection.window.os_sample(*position);
            Some((
                frame,
                projection.project_pointer(self.menu.pointer).subpixel(),
            ))
        } else {
            None
        };
        let margin = !synthetic
            && match (&event, movement) {
                (WindowEvent::CursorMoved { .. }, Some((frame, cursor))) => !frame.contains(cursor),
                (WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. }, _) => {
                    let frame = self.gui_frame();
                    frame.clip().is_some()
                        && !frame.contains(self.projected_menu_pointer().subpixel())
                }
                _ => false,
            };
        if !synthetic {
            match &event {
                WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    button,
                    ..
                } if margin => {
                    self.menu.margin_buttons.insert(*button);
                    return Ok(());
                }
                WindowEvent::MouseInput {
                    state: ElementState::Released,
                    button,
                    ..
                } if self.menu.margin_buttons.remove(button) => return Ok(()),
                WindowEvent::MouseWheel { .. } if margin => return Ok(()),
                _ => {}
            }
            if !margin {
                self.menu_key_focus_mouse(&event);
            }
        }
        if let Some((_, cursor)) = movement
            && (!margin || self.menu.key_focus.is_none())
        {
            self.menu.cursor = cursor;
        }
        let f11 = matches!(&event, WindowEvent::KeyboardInput { event, .. }
            if event.physical_key == PhysicalKey::Code(KeyCode::F11));
        if !f11 && !synthetic && !margin {
            super::narrator::narrate_input(&mut self.menu.narration, &event, self.menu.cursor);
        }
        // Screen.keyPressed: Tab, the arrows and Enter move and press the
        // focus, unless the focused widget or the screen keeps them.
        if let WindowEvent::KeyboardInput {
            event: key_event, ..
        } = &event
            && key_event.state == ElementState::Pressed
            && let PhysicalKey::Code(key) = key_event.physical_key
            && self.menu_key_focus(event_loop, key)
        {
            return Ok(());
        }
        match event {
            WindowEvent::CloseRequested => {
                if !self.settings.quit_shortcuts
                    && sunrise_client::input::is_quit_shortcut_down(
                        self.menu.modifiers,
                        &self.menu.physical_keys,
                    )
                {
                    return Ok(());
                }
                self.save_menu_settings();
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                self.menu.window_pointer_space.take();
                if let Some(r) = &mut self.renderer {
                    r.resize(size.width, size.height);
                }
                self.apply_menu_settings();
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                self.menu.window_pointer_space.take();
                self.update_menu_cursor();
            }
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::ModifiersChanged(modifiers) => self.menu.modifiers = modifiers.state(),
            // `PackSelectionScreen.onFilesDrop`: a pack dropped on the window
            // joins the Create New World screen's data packs.
            WindowEvent::DroppedFile(path) => {
                let frame = self.gui_frame();
                let handled = self.menu.options_open
                    && self.gui.as_ref().is_some_and(|gui| {
                        self.menu
                            .options
                            .drop_resource_pack(path.clone(), &gui.atlas, frame.size())
                    });
                if !handled && let Some(title) = &mut self.menu.title {
                    title.drop_file(path);
                }
            }
            WindowEvent::Focused(false) => {
                self.menu.modifiers = ModifiersState::empty();
                self.menu.physical_keys.clear();
                self.menu.margin_buttons.clear();
                self.menu.dragging = false;
                if let Some(title) = &mut self.menu.title {
                    title.release();
                    title.release_field();
                }
                let events = self.menu.options.release();
                self.menu_option_events(events);
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed && self.menu.pending.is_some() =>
            {
                if event.physical_key == PhysicalKey::Code(KeyCode::Escape) {
                    self.menu.pending = None;
                }
            }
            _ if self.gui.is_none() || self.menu.pending.is_some() => {}
            WindowEvent::KeyboardInput { event, .. } if self.menu.win.is_some() => {
                // Android's back key, as Escape.
                if event.logical_key
                    == winit::keyboard::Key::Named(winit::keyboard::NamedKey::BrowserBack)
                {
                    self.menu.win = None;
                } else if let PhysicalKey::Code(code) = event.physical_key {
                    let pressed = event.state == ElementState::Pressed;
                    if code == KeyCode::Escape && pressed {
                        self.menu.win = None;
                    } else if let Some(key) = sunrise_client::win_screen::Key::from_code(code)
                        && let Some((win, _)) = &mut self.menu.win
                    {
                        win.key(key, pressed);
                    }
                }
            }
            WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. }
                if self.menu.win.is_some() => {}
            WindowEvent::CursorMoved { .. } => {
                let (frame, cursor) = movement.expect("cursor movement was projected");
                if self.menu.options_open && self.menu.dragging {
                    self.menu_options_click_in(frame, cursor, true, false);
                } else if let (Some(title), Some(gui)) = (&mut self.menu.title, &self.gui) {
                    title.drag(cursor, frame.size());
                    title.drag_field(&gui.atlas, cursor.0);
                }
            }
            WindowEvent::MouseInput { state, button, .. } if self.menu.options_open => {
                if state == ElementState::Pressed && self.menu.options.waiting_for_mouse() {
                    self.menu.options.modifiers = glfw_modifiers(self.menu.modifiers);
                    let events = self.menu.options.bind_mouse(&mut self.settings, button);
                    self.menu_option_events(events);
                } else if matches!(button, MouseButton::Left | MouseButton::Right) {
                    if state == ElementState::Pressed {
                        self.menu.dragging = button == MouseButton::Left;
                        self.menu_options_click(false, button == MouseButton::Right);
                    } else if button == MouseButton::Left {
                        self.menu.dragging = false;
                        let events = self.menu.options.release();
                        self.menu_option_events(events);
                    }
                }
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                let frame = self.gui_frame();
                if let (Some(title), Some(gui)) = (&mut self.menu.title, &self.gui) {
                    if state == ElementState::Released {
                        title.release();
                        title.release_field();
                    } else {
                        let (action, sound) =
                            title.click(self.menu.cursor.0, self.menu.cursor.1, frame.size());
                        if sound && let Some(audio) = &mut self.audio {
                            audio.play_button_click();
                        }
                        title.press_field(
                            &gui.atlas,
                            self.menu.cursor,
                            frame.size(),
                            self.menu.modifiers.shift_key(),
                        );
                        title.press_rules(&gui.atlas, self.menu.cursor, frame.size());
                        self.menu_action(event_loop, action);
                    }
                }
            }
            // AbstractSelectionList.mouseClicked: a world row takes a click
            // of any button, so the middle one selects it without joining.
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Middle,
                ..
            } => {
                let frame = self.gui_frame();
                if let Some(title) = &mut self.menu.title {
                    title.select_world_at(self.menu.cursor.0, self.menu.cursor.1, frame.size());
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let raw = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => (p.y / 30.0) as f32,
                };
                // A phone's pixel scrolls are a finger's (touch.rs): they only scroll, as in game.
                let finger =
                    cfg!(target_os = "android") && matches!(delta, MouseScrollDelta::PixelDelta(_));
                let amount = if self.settings.discrete_scroll && !finger {
                    sunrise_client::mouse::java_signum(f64::from(raw)) as f32
                } else {
                    raw
                } * self.settings.mouse_wheel_sensitivity as f32;
                let frame = self.gui_frame();
                if self.menu.options_open && finger {
                    self.menu.options.finger_scroll_at(
                        &self.settings,
                        frame.size(),
                        self.menu.cursor,
                        amount,
                    );
                } else if self.menu.options_open {
                    let events = self.menu.options.wheel(
                        &mut self.settings,
                        frame.size(),
                        self.menu.cursor,
                        frame.target.map(|axis| axis as i32),
                        amount,
                    );
                    self.menu_option_events(events);
                } else if let Some(title) = &mut self.menu.title {
                    // Starling: a finger's drag scrolls and never cycles a button.
                    if finger {
                        title.finger_scroll(amount, self.menu.cursor, frame.size());
                    } else {
                        title.scroll_worlds(amount, self.menu.cursor, frame.size());
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Released && self.menu.options_open =>
            {
                if let PhysicalKey::Code(key) = event.physical_key {
                    self.menu.options.modifiers = glfw_modifiers(self.menu.modifiers);
                    let events = self.menu.options.key_released(&mut self.settings, key);
                    self.menu_option_events(events);
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                if event.physical_key == PhysicalKey::Code(KeyCode::F11) {
                    self.settings.fullscreen = !self.settings.fullscreen;
                    self.apply_menu_settings();
                    self.save_menu_settings();
                } else if self.menu.options_open {
                    let shortcut = self.menu.shortcut(&event);
                    let atlas = &self.gui.as_ref().unwrap().atlas;
                    let handled = shortcut.is_some_and(|s| {
                        self.menu
                            .options
                            .shortcut(atlas, s, &mut self.menu.clipboard)
                    });
                    if !handled && let PhysicalKey::Code(key) = event.physical_key {
                        self.menu.options.modifiers = glfw_modifiers(self.menu.modifiers);
                        let events = self.menu.options.key(
                            &mut self.settings,
                            atlas,
                            key,
                            event.text.as_deref(),
                        );
                        self.menu_option_events(events);
                    }
                } else {
                    let frame = self.gui_frame();
                    let action = self.menu.title_key(&event, frame.size());
                    self.menu_action(event_loop, action);
                }
            }
            _ => {}
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub fn draw_menu(&mut self, batch: &mut HudBatch) {
        self.draw_menu_in(self.gui_frame(), batch)
    }

    #[inline(always)]
    pub fn draw_menu_in(&mut self, frame: GuiFrame, batch: &mut HudBatch) {
        self.menu.options.diagnostics_status = super::diagnostics::status();
        if let Some(r) = &self.renderer {
            self.menu
                .options
                .diagnostics_status
                .push(sunrise_client::lang::tr(
                    "starling.diagnostics.hardware",
                    &[&r.info.name, &format!("{:?}", r.info.backend)],
                ));
        }
        self.menu_button_image();
        // The buttons crates add to the title screen show by what is installed now
        // (`sunrise_hooks::title`), as on the game's own title screen.
        self.sync_title_mods();
        let logs = sunrise_level::logging::recent_lines();
        self.menu.narration_hover = None;
        let Some(gui) = &self.gui else {
            sunrise_client::ui_theme::draw_boot(&self.boot, batch, &logs);
            return;
        };
        let hover = (frame.clip().is_some() || self.menu.key_focus.is_none()).then(|| {
            let pointer = frame
                .with_pointer_space(self.menu_pointer_space(frame.target))
                .pointer_to_gui(self.menu.pointer);
            frame.hover(pointer)
        });
        self.menu.narration_hover = hover.filter(|_| frame.clip().is_some());
        let cursor = if self.menu.key_focus.is_some() {
            self.menu.cursor
        } else {
            hover.unwrap_or(self.menu.cursor)
        };
        // `Gui.setScreen` clears the focus of the screen it leaves
        // (`Screen.clearFocus`): the title behind the options, and the one
        // that comes back, start with no button highlighted.
        let screen = self.menu.key_screen();
        if super::menu_focus::another_screen_is_front(&mut self.menu.focus_screen, screen) {
            self.menu.options.clear_click_focus();
            if let Some(title) = self.menu.title.as_mut()
                && !matches!(title.mode, sunrise_client::title::Mode::MissingMods { .. })
            {
                title.focused_button = None;
            }
        }

        // A content build holds the menu too: its line says what the wait is for.
        if self.menu.pending.is_some() || self.progress.noted().is_some() {
            let bar = self
                .bar
                .ease(self.progress.fraction(), std::time::Instant::now());
            sunrise_client::level_loading::draw_loading_overlay(
                batch,
                &gui.atlas,
                bar,
                sunrise_client::level_loading::OverlayFade::OPAQUE,
                self.settings.file.bool("darkMojangStudiosBackground"),
            );
            let (bars, lines) = super::startup_progress::shown();
            sunrise_client::level_loading::draw_mod_progress(batch, &gui.atlas, &bars, &lines);
        } else if let Some((win, frame)) = &mut self.menu.win {
            let now = Instant::now();
            // 20 ticks a second: the startup menu runs no tick rate.
            let delta_ticks = now.duration_since(*frame).as_secs_f32() * 20.0;
            *frame = now;
            sunrise_client::widgets::begin_screen(|| win.screen_info());
            win.advance(delta_ticks);
            win.draw_background(batch, &gui.atlas, Default::default());
            win.draw_contents(batch, &gui.atlas);
            if win.finished(batch.height) {
                self.menu.win = None;
            }
        } else if self.menu.options_open {
            let output = self
                .renderer
                .as_ref()
                .map_or(Default::default(), |r| r.output());
            self.menu
                .options
                .draw_background(&self.settings, output, batch, &gui.atlas);
            self.menu
                .options
                .draw_contents(&self.settings, batch, &gui.atlas, cursor);
            self.menu.options.draw_overlays(batch, &gui.atlas, cursor);
        } else if let Some(title) = &mut self.menu.title {
            title.poll_backup();
            if std::mem::take(&mut title.onboarding_finished) {
                // Options.onboardingAccessibilityFinished.
                self.settings.file.set(
                    "onboardAccessibility",
                    sunrise_client::options_file::V::Bool(false),
                );
                self.settings
                    .save(&sunrise_gameplay_common::game::options_path());
            }
            for found in title.lan_found_narrations(frame.size()) {
                sunrise_narrator::say_system_queued(&found.plain());
            }
            let items = match &self.loaded {
                Some(Ok(loaded)) => loaded.client_pack.as_ref().map(|p| &*p.item_renderer),
                _ => None,
            };
            let nav = self
                .menu
                .key_focus
                .filter(|_| self.menu.pending.is_none() && self.menu.win.is_none())
                .and_then(|t| {
                    title.nav_focus_at(batch.width.ceil(), batch.height.ceil(), t.center())
                });
            let tooltip_focus = sunrise_client::title::TooltipFocus {
                nav,
                keyboard_input: nav.is_some(),
            };
            title.draw_with_items(
                &gui.atlas,
                items,
                batch,
                cursor,
                self.settings.file.bool("hideSplashTexts"),
                self.settings.file.bool("hideServerAddress"),
                tooltip_focus,
                &mut |_, _| {},
            );
        }
        if let Some(focus) = self.menu.key_focus
            && self.menu.pending.is_none()
            && self.menu.win.is_none()
        {
            key_focus::draw_outline(&gui.atlas, batch, focus);
        }
        // No ClientHost exists while resources load. Toast candidates are
        // admitted on handoff to Game, before their first animation or sound.
    }

    pub(in crate::game::client_side) fn restart_menu_resources(&mut self) -> Result<()> {
        if !self.menu.reload_packs || self.loaded.is_none() {
            return Ok(());
        }
        if let Some(Ok(loaded)) = &mut self.loaded {
            if let Some(loader) = &loaded.rest_loader
                && !loader.ready()?
            {
                return Ok(());
            }
            if let Some(loader) = loaded.rest_loader.take()
                && let Err(error) = loader.finish()
            {
                log::warn!("Sunrise: replaced resource generation failed: {error}");
            }
        }
        self.loaded = None;
        self.delivered = false;
        if let Some(handle) = self.handle.take() {
            handle.join().map_err(|payload| {
                format!("resource loader panicked: {}", panic_text(payload.as_ref()))
            })?;
        }
        self.progress = Progress::new();
        let options = self.options.as_ref().ok_or("loading already finished")?;
        let (receiver, handle) = spawn_loader(
            options,
            &self.settings,
            self.menu.pack_selection_revision,
            options.execution_role.into(),
            &self.vanilla_root,
            self.started,
            &self.progress,
            &self.max_atlas_size,
        )?;
        self.follow_loader(receiver, handle);
        self.menu.reload_packs = false;
        Ok(())
    }
}

/// The Mods screen before a game exists lists the installed packages as `Game::start_mods`
/// does, without what loading finds out (refusals, the native mods built in).
fn list_menu_mods(mods: &mut sunrise_mod_package::mod_list::ModList) {
    use sunrise_mod_package::mod_list::{DIR, Installed, ModInfo};
    mods.installed.clear();
    mods.info.clear();
    for path in sunrise_mod_package::find(&sunrise_gameplay_common::game::game_dir().join(DIR)) {
        let Ok(package) = sunrise_mod_package::Package::read_for_game(&path) else {
            continue;
        };
        let m = &package.manifest;
        mods.info
            .insert(m.id.clone(), ModInfo::of(m, package.icon.as_ref()));
        mods.installed.push(Installed {
            id: m.id.clone(),
            title: format!("{} {}", m.name, m.version),
            description: m.description.clone(),
            problem: None,
            dev: false,
            native: None,
        });
    }
}

#[cfg(test)]
mod tests {
    #[path = "../startup_menu/tests/starling.rs"]
    mod starling;
    #[allow(unused_imports)]
    use self::starling::*;
    use super::*;

    #[test]
    #[ignore = "daily"]
    #[cfg(any())]
    fn queued_creation_is_reconciled_at_handoff() {
        use mod_api::{Hooks, Registrar, RegistrationContext};
        use sunrise_game_data::gamerules::Value;
        struct Mod;
        #[mod_api::__subscriptions]
        impl Hooks for Mod {
            fn register(&self, registrar: &mut dyn Registrar, _: &RegistrationContext) {
                registrar.game_rule_category("machines").unwrap();
                registrar
                    .game_rule_bool("enabled", "example:machines", true)
                    .unwrap();
            }
        }
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new("example", Box::new(Mod))].into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_client_game(|game| {
                let saves = std::env::temp_dir()
                    .join(format!("sunrise-startup-rules-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&saves);
                let mut title = game.new_title(saves);
                title.enter_singleplayer();
                let Action::Create { mut options, .. } = title.create_action() else {
                    panic!("creation")
                };
                options.rules.set("keep_inventory", Value::Bool(true));
                let mut menu = StartupMenu {
                    title: Some(title),
                    pending: Some(PendingWorldEntry::Local {
                        folder: "test".into(),
                        name: None,
                        seed: Some(1),
                        creative: true,
                        create: Some(Box::new(options)),
                    }),
                    ..Default::default()
                };
                menu.handoff(game);
                let Some(PendingWorldEntry::Local {
                    create: Some(options),
                    ..
                }) = &game.client.pending_entry.0
                else {
                    panic!("pending")
                };
                assert_eq!(
                    options.rules.get("example:enabled"),
                    Some(Value::Bool(true))
                );
                assert_eq!(options.rules.get("keep_inventory"), Some(Value::Bool(true)));
                let request = super::super::world_loading::WorldRequest::new(
                    "test",
                    None,
                    None,
                    true,
                    Some(options),
                    options.rules.registry().clone(),
                )
                .unwrap();
                assert!(Arc::ptr_eq(
                    &request.rule_registry,
                    options.rules.registry()
                ));
            })
        });
    }

    #[test]
    fn queued_server_keeps_address_player_identity_and_lan_kind() {
        let mut menu = StartupMenu::default();
        menu.queue_entry(
            Action::Connect {
                address: "localhost:25565".into(),
                name: None,
                lan: true,
                realm: false,
            },
            "Guest".into(),
        );
        assert!(
            matches!(menu.pending.take(), Some(PendingWorldEntry::Server { address, name, lan: true, .. })
            if address == "localhost:25565" && name == "Guest")
        );
        assert!(menu.pending.take().is_none(), "an entry is consumed once");
    }
}
