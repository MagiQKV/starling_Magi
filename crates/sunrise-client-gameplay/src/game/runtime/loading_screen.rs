//! The loading screen while the resources load (`Loading`), the window's app before the game
//! takes over (`App`), and the checks a start makes first: missing or damaged prepared files,
//! an unclean last exit, a fullscreen the window system could not show.
use super::*;
#[cfg(feature = "client")]
use crate::game::client_side::{
    launch_options_client::is_client_start, resource_tables_client::UiResources,
    window_handler::follow_keymap,
};
use sunrise_gameplay_common::game::integrated_link::{
    ProfileResolverFactory, RunComponentHarness, Serve,
};
use sunrise_sim::lan::SessionVerifier;
#[path = "loading_screen/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;

/// The window system ended the event loop with a failure (on Linux, a compositor dropping the
/// connection after a protocol error) while fullscreen was on: the next start opens windowed, so a
/// fullscreen the system can't show doesn't crash every launch (#2904).
#[cfg(feature = "client")]
pub(in crate::game) fn leave_fullscreen_after(
    result: &std::result::Result<(), EventLoopError>,
    settings: &mut Settings,
) {
    if matches!(result, Err(EventLoopError::ExitFailure(_))) && settings.fullscreen {
        settings.fullscreen = false;
        settings.save(&sunrise_gameplay_common::game::options_path());
        log::warn!(
            "the window system closed the game in fullscreen; the next start opens windowed"
        );
    }
}

#[cfg(feature = "client")]
pub fn run_event_loop(mut game: crate::game::ClientGame<'_>) -> Result<()> {
    // Minecraft.onGameLoadFinished: a start that made it this far is clean.
    if is_client_start(&game.options) && game.options.headless {
        game.client.settings.file.set(
            "startedCleanly",
            sunrise_client::options_file::V::Bool(true),
        );
        game.client
            .settings
            .save(&sunrise_gameplay_common::game::options_path());
    }
    if game.options.headless {
        return game.with_here(|game, lp| {
            // No display to open winit's loop on: the game's own loop.
            game.run_headless(lp);
            // narrator::start ran for it too (options.txt's narrator setting).
            narrator::stop();
            let result =
                write_report(lp, game).and_then(|()| game.error.take().map_or(Ok(()), Err));
            if is_client_start(&game.options) {
                game.native_client_stopped(lp);
                game.native_game_shutting_down(lp);
            }
            result
        });
    }
    let result = event_loop()?.run_app(&mut game);
    narrator::stop();
    leave_fullscreen_after(&result, &mut game.client.settings);
    game.with_here(|game, lp| {
        let result = result
            .map_err(Into::into)
            .and_then(|()| write_report(lp, game))
            .and_then(|()| game.error.take().map_or(Ok(()), Err));
        if is_client_start(&game.options) {
            game.native_client_stopped(lp);
            game.native_game_shutting_down(lp);
        }
        result
    })
}

/// The loading screen's state while the worker loads the resources.
#[cfg(feature = "client")]
pub struct Loading {
    pub serve_integrated: Serve,
    pub run_component_harness: RunComponentHarness,
    pub profile_resolver: ProfileResolverFactory,
    pub session_verifier: SessionVerifier,
    pub window: Option<Arc<Window>>,
    pub renderer: Option<Renderer>,
    /// What the loading screen draws with until the world's renderer is built from it
    /// (`finish`): the panorama and the HUD, and none of the world's pipelines.
    pub boot_renderer: Option<sunrise_client::gfx::boot::BootRenderer>,
    /// The world's renderer, made on the boot renderer's device while the title stays up.
    pub world_renderer: Option<WorldRenderer>,
    /// The pick's HDR request as the world's renderer was made for it (`startup_pack_shape`),
    /// which the game keeps (`NativeShaders::pick_hdr`).
    pub pick_hdr: shader_packs::PickHdr,
    /// The opened GPU device's `max_texture_dimension_2d`, shared with the background loader.
    pub max_atlas_size: Arc<AtomicU32>,
    /// The boot screen's atlas, until the pack's GUI atlas replaces it.
    pub boot: sunrise_client::hud::HudAtlas,
    pub gui: Option<UiResources>,
    pub settings: Settings,
    pub fullscreen: sunrise_client::window::FullscreenState,
    pub video_modes: sunrise_client::window::VideoModeList,
    pub options: Option<Options>,
    pub vanilla_root: PathBuf,
    pub pack_error: Option<String>,
    pub started: Instant,
    pub panorama_rotation: sunrise_client::gfx::panorama::Rotation,
    pub progress: Progress,
    /// The bar as drawn, easing toward `progress` (`LoadingOverlay.currentProgress`).
    pub bar: sunrise_client::level_loading::OverlayBar,
    pub receiver: Receiver<LoaderMsg>,
    pub loaded: Option<std::result::Result<Loaded, super::resource_loader::LoaderFailure>>,
    /// The loader's `Done` arrived: its channel closing afterwards is expected.
    pub delivered: bool,
    pub handle: Option<JoinHandle<()>>,
    pub shown: bool,
    /// When the menu bundle arrived (`set_ui`), and whether a title frame with
    /// it was presented since: the world renderer waits for that frame
    /// (`ready_for_handoff`).
    pub ui_at: Option<Instant>,
    pub title_drawn: bool,
    pub menu: startup_menu::StartupMenu,
    /// Why the resources did not load, kept on screen instead of quitting where no terminal
    /// shows the error (Android).
    pub failure: Option<String>,
    /// Android: the game set up on the phone in place of that failure (game/setup.rs).
    pub setup: setup::Setup,
    /// The finger acting as the mouse (sunrise_client::touch::TouchPointer).
    pub touch_pointer: sunrise_client::touch::TouchPointer,
    /// Files handed to the game from outside: prepared resources end the failure.
    pub imports: imports::Imports,
    /// The sound output, opened once the first frame is up so the menu clicks before the game
    /// loads (Game takes it over at the handoff).
    pub audio: Option<Audio>,
    /// The sound events, read on a thread of their own from the start.
    pub sound_registry: Option<JoinHandle<sunrise_client::sound_events::SoundRegistry>>,
    /// The window is in the background (Android): the game waits for it to take over, since
    /// its renderer needs the window's surface (one asked for meanwhile, as a screen recorder's
    /// prompt over the app, ended the start).
    pub suspended: bool,
    pub error: Option<Box<dyn std::error::Error>>,
}
/// How long the handoff waits for the first title frame before building the
/// world renderer anyway (a hidden window may never be asked to redraw).
pub(in crate::game) const TITLE_FRAME_WAIT: Duration = Duration::from_secs(1);
#[cfg(feature = "client")]
impl Loading {
    // Starling's start reads `loaded` itself; the tests still take the worker's result here.
    #[cfg_attr(not(test), allow(dead_code))]
    /// Reconstitute the main-thread error without erasing declaration refusals.
    pub fn take_worker_result(&mut self) -> Option<Result<Loaded>> {
        self.loaded.take().map(|result| result.map_err(Into::into))
    }

    /// The handoff and, offscreen, the world renderer's build run on the main
    /// thread, so either before the title is on the screen holds the title back.
    /// Wait for one title frame first, unless a world is waiting to open.
    pub fn ready_for_handoff(&self) -> bool {
        self.title_drawn
            || (self.show_startup_console() && self.shown)
            || self.menu.pending.is_some()
            || self.ui_at.is_none_or(|at| at.elapsed() >= TITLE_FRAME_WAIT)
    }
    pub(in crate::game::client_side) fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.suspended = false;
        if let Some(window) = &self.window {
            // Back from the background (Android), as Game::resumed.
            let size = window.inner_size();
            if let Some(r) = &mut self.renderer
                && let Err(e) = r.resume(size.width, size.height)
            {
                log::warn!("Sunrise: the window's surface did not come back: {e}");
            }
            if let Some(boot) = &mut self.boot_renderer
                && let Err(e) = boot.resume(size.width, size.height)
            {
                log::warn!("Sunrise: the window's surface did not come back: {e}");
            }
            window.request_redraw();
            return;
        }
        // The Window constructor: created fullscreen when options.txt or --fullscreen says so.
        let fullscreen =
            self.settings.fullscreen || self.options.as_ref().is_some_and(|o| o.fullscreen);
        let size = self
            .options
            .as_ref()
            .map_or([1280, 720], |o| o.window_size)
            .map(f64::from);
        self.fullscreen = sunrise_client::window::FullscreenState::new(fullscreen);
        let attributes = sunrise_client::window::with_icon(
            Window::default_attributes().with_title(super::window_title::base()),
        );
        // Wayland names the window by its app id, which the horizon.desktop entry matches.
        #[cfg(target_os = "linux")]
        let attributes = winit::platform::wayland::WindowAttributesExtWayland::with_name(
            attributes, "sunrise", "sunrise",
        );
        // `--offscreen` renders into a texture: its window would only show white.
        let window_step = startup::step("window.create");
        let window = match event_loop.create_window(
            attributes
                .with_inner_size(winit::dpi::LogicalSize::new(size[0], size[1]))
                .with_fullscreen(fullscreen.then_some(winit::window::Fullscreen::Borderless(None)))
                .with_visible(!self.options.as_ref().is_some_and(|o| o.offscreen)),
        ) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                self.error = Some(e.into());
                event_loop.exit();
                return;
            }
        };
        sunrise_client::window::settle_created_fullscreen(&window, fullscreen);
        #[cfg(target_os = "windows")]
        if let Some(hwnd) = hwnd(&window) {
            sunrise_threads::system_menu::suppress(hwnd);
        }
        drop(window_step);
        // The renderer takes seconds to build and winit's window sits white
        // until the first frame presents, so paint the boot screen on it and
        // keep repainting it as the console's lines arrive; the wgpu frames
        // redraw the same design when they start. GDI is unsafe:
        // sunrise-threads holds it (this crate forbids unsafe code).
        #[cfg(target_os = "windows")]
        // In the fonts given to `menu_style`; with none, the window stays as it is.
        let boot_paint_stop = hwnd(&window)
            .zip(sunrise_client::menu_style::get().fonts)
            .map(|(hwnd, fonts)| {
                let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let repaint_stop = stop.clone();
                std::thread::spawn(move || {
                    while !repaint_stop.load(std::sync::atomic::Ordering::Relaxed) {
                        sunrise_threads::boot_paint::paint(
                            hwnd,
                            fonts.semibold,
                            fonts.mono,
                            &sunrise_level::logging::recent_lines(),
                        );
                        std::thread::sleep(std::time::Duration::from_millis(300));
                    }
                });
                stop
            });
        let offscreen = self.options.as_ref().is_some_and(|o| o.offscreen);
        let boot_step = startup::step("renderer.boot");
        // The menu bundle may have come before the window (Android's setup puts its skin on
        // while the surface is still on its way; `set_ui` then had no window to build for):
        // its atlas, not the boot screen's, is the one its screens' text and sprites name.
        let (atlas, panorama) = match &self.gui {
            Some(gui) => (&gui.atlas, Some(&gui.panorama)),
            None => (&self.boot, None),
        };
        // Offscreen has no window for a loading screen, so it keeps the old path and builds the
        // world's renderer at once; everything else draws with the boot renderer and hands it the
        // open device at `finish`.
        let failed = if offscreen {
            match loading_renderer(
                window.clone(),
                offscreen,
                Some(atlas),
                panorama,
                None,
                self.settings.sunrise.api,
            ) {
                Ok(r) => {
                    self.max_atlas_size.store(
                        r.device.limits().max_texture_dimension_2d,
                        Ordering::Relaxed,
                    );
                    self.renderer = Some(r);
                    None
                }
                Err(e) => Some(e),
            }
        } else {
            match boot_renderer(
                window.clone(),
                Some(atlas),
                panorama,
                self.settings.sunrise.api,
            ) {
                Ok(boot) => {
                    self.max_atlas_size
                        .store(boot.max_atlas_size(), Ordering::Relaxed);
                    self.boot_renderer = Some(boot);
                    None
                }
                Err(e) => Some(e),
            }
        };
        if self.gui.is_some() {
            self.ui_at = Some(Instant::now());
        }
        match failed {
            None => {}
            Some(e) => {
                #[cfg(target_os = "windows")]
                if let Some(stop) = &boot_paint_stop {
                    stop.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                self.error = Some(e);
                event_loop.exit();
                return;
            }
        }
        drop(boot_step);
        // The wgpu frames take the window over: stop the boot paint thread
        // before the first one presents.
        #[cfg(target_os = "windows")]
        if let Some(stop) = &boot_paint_stop {
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }

        self.window = Some(window);
    }
    pub(in crate::game::client_side) fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        id: WindowId,
        mut event: WindowEvent,
    ) {
        if self.window.as_ref().is_none_or(|w| w.id() != id) {
            return;
        }
        #[cfg(target_os = "android")]
        if self.onboarding_input(&event) {
            return;
        }
        if self.show_startup_console()
            && matches!(
                event,
                WindowEvent::Touch(_)
                    | WindowEvent::MouseInput { .. }
                    | WindowEvent::KeyboardInput { .. }
            )
        {
            return;
        }
        if self.failure.is_some()
            && !self.menu.options_open
            && let WindowEvent::KeyboardInput { event, .. } = &event
            && self.setup_key_event(event)
        {
            return;
        }
        if self.menu_touch_editor_event(&event) {
            return;
        }
        if let WindowEvent::Touch(touch) = &event
            && self.credits_touch(touch)
        {
            return;
        }
        // The failure screen: the setup's buttons (Android; its settings are the menu's), else a
        // tap picks the prepared resources to import.
        if self.failure.is_some()
            && !self.menu.options_open
            && let WindowEvent::Touch(touch) = &event
        {
            if sunrise_client::platform::registered() {
                self.setup_touch(touch);
            } else if touch.phase == winit::event::TouchPhase::Ended
                && !sunrise_client::platform::pick_file()
            {
                log::warn!("Sunrise: no file picker to import resources with");
            }
            return;
        }
        follow_keymap(&mut event);
        let events = match &event {
            WindowEvent::Touch(touch) => {
                let size = self.window.as_ref().map_or([1, 1], |w| {
                    let s = w.inner_size();
                    [s.width, s.height]
                });
                let slop = sunrise_client::touch::slop(size[0] as f32, size[1] as f32);
                // Lists follow the finger one to one at this GUI scale.
                self.touch_pointer.set_gui_scale(
                    HudBatch::new(size, self.settings.gui_scale_inputs()).scale,
                    self.settings.mouse_wheel_sensitivity as f32,
                );
                // A finger on an option's button scrolls whichever way it moves, as in game.
                if touch.phase == winit::event::TouchPhase::Started
                    && !self.touch_pointer.down()
                    && self.menu_options_button_at(touch)
                {
                    self.touch_pointer.prefer_scroll();
                } else if touch.phase == winit::event::TouchPhase::Started
                    && !self.touch_pointer.down()
                    && self.menu_options_slider_at(touch)
                {
                    self.touch_pointer.prefer_slider();
                }
                self.touch_pointer.event(touch, slop, Instant::now())
            }
            _ => vec![event],
        };
        for event in events {
            if let Err(error) = self.menu_event(event_loop, event) {
                self.error = Some(error);
                event_loop.exit();
                return;
            }
        }
    }
    /// The menu bundle arrived: rebuild the loading screen with the real atlas
    /// and title panorama.
    pub fn set_ui(
        &mut self,
        mut gui: UiResources,
        root: PathBuf,
        source: sunrise_assets::resource_source::ResourceSource,
    ) {
        log::info!(
            "Sunrise: loading the title artwork after {} ms",
            self.started.elapsed().as_millis()
        );
        if let Some(renderer) = &self.renderer
            && let Err(error) = gui.stitch_for_device(
                &source,
                &self.vanilla_root,
                renderer.device.limits().max_texture_dimension_2d,
            )
        {
            self.error = Some(error);
            return;
        }
        let additional = self.options.as_ref().map_or_else(Vec::new, |options| {
            sunrise_gameplay_common::game::pack_discovery::data_packs(&options.mods)
        });
        self.menu.set_root(
            root,
            source,
            &self.settings,
            additional.into(),
            &gui.splashes,
        );
        self.gui = Some(gui);
        self.setup.starting = false;
        self.title_drawn = false;
        sunrise_client::ui_theme::reset_atlas();
        self.apply_menu_settings();
        let Some(window) = self.window.clone() else {
            return;
        };
        let offscreen = self.options.as_ref().is_some_and(|o| o.offscreen);
        let bundle = self.gui.as_ref().expect("the menu bundle was just set");
        let _step = startup::step("renderer.title_artwork");
        // The boot renderer keeps its device: the bundle's atlas and panorama are two pipelines
        // on it, where the whole renderer was built again here before.
        if let Some(boot) = &mut self.boot_renderer {
            if let Err(e) = boot_set_ui(boot, &bundle.atlas, &bundle.panorama) {
                self.error = Some(e);
            }
        } else {
            if let Some(renderer) = &mut self.renderer {
                renderer.release_surface();
            }
            match loading_renderer(
                window,
                offscreen,
                Some(&bundle.atlas),
                Some(&bundle.panorama),
                self.renderer.as_ref(),
                self.settings.sunrise.api,
            ) {
                Ok(r) => {
                    self.renderer = Some(r);
                }
                Err(e) => self.error = Some(e),
            }
        }
        // The title frame's wait starts once its renderer is built.
        self.ui_at = Some(Instant::now());
    }
    pub(in crate::game::client_side) fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // The loop may run once more after exit(): keep the first error, the
        // one that ended loading.
        if self.error.is_some() {
            event_loop.exit();
            return;
        }
        if sunrise_threads::stop_requests() > 0 {
            // No world is open yet: nothing to save.
            event_loop.exit();
            return;
        }
        if self.setup.onboarding_visible() {
            #[cfg(target_os = "android")]
            if self.finish_saved_onboarding() {
                return;
            }
            // Draw the first frame explicitly, then redraw only for input and window events.
            if !self.shown
                && !self.suspended
                && let Some(window) = &self.window
            {
                window.request_redraw();
            }
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        }
        if self.failure.is_some() {
            // Prepared resources handed in (Android's "Open with" or the picker): load again.
            if self.imports.poll(&self.vanilla_root)
                == Some(sunrise_client::import::Kind::Resources)
                && let Err(e) = self.retry()
            {
                self.failure = Some(e.to_string());
            }
            self.play_import_sounds();
            if self.failure.is_some() && sunrise_client::platform::registered() {
                self.poll_setup();
            }
            if let Some(w) = &self.window {
                w.request_redraw();
            }
            // The import banner moves: every frame while it shows.
            let frame = if self.imports.animating() {
                Duration::from_millis(16)
            } else {
                self.setup
                    .frame(self.menu.options_open || self.menu_touch_editing())
            };
            event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + frame));
            return;
        }
        if let Err(error) = self.poll_menu_resources() {
            self.error = Some(error);
            event_loop.exit();
            return;
        }
        if self.renderer.as_ref().is_some_and(|r| r.detached)
            || self.boot_renderer.as_ref().is_some_and(|b| b.detached)
        {
            // In the background (Android), as Game::about_to_wait.
            event_loop.set_control_flow(ControlFlow::WaitUntil(
                Instant::now() + Duration::from_millis(100),
            ));
            return;
        }
        self.poll_menu_realms(event_loop);
        if self.show_startup_console() && self.shown {
            let console_due = self
                .menu
                .diagnostic_frame
                .is_none_or(|last| last.elapsed() >= Duration::from_millis(200));
            // Poll the loader without competing for the device while the game renderer builds.
            if self.world_renderer.is_none()
                && console_due
                && let Some(w) = &self.window
            {
                w.request_redraw();
            }
            event_loop.set_control_flow(ControlFlow::WaitUntil(
                Instant::now() + Duration::from_millis(16),
            ));
            return;
        }
        if let Some(next) = loading_frame_due(self.menu.diagnostic_frame) {
            event_loop.set_control_flow(ControlFlow::WaitUntil(next));
            return;
        }
        if let Some(w) = &self.window {
            if self.options.as_ref().is_some_and(|o| o.offscreen) {
                self.draw();
            } else {
                w.request_redraw();
            }
        }
        event_loop.set_control_flow(ControlFlow::Poll);
    }
    pub(in crate::game::client_side) fn draw(&mut self) {
        let console = self.show_startup_console();
        let onboarding = self.setup.onboarding_visible();
        if onboarding && self.setup.onboarding_already_chosen() {
            return;
        }
        // Android may still deliver a redraw queued just before the renderer started building.
        if console && !onboarding && self.shown && self.world_renderer.is_some() {
            return;
        }
        let _frame = startup::step("loading.frame");
        let diagnostic_started = Instant::now();
        let diagnostic_elapsed = self
            .menu
            .diagnostic_frame
            .replace(diagnostic_started)
            .map(|at| diagnostic_started.duration_since(at).as_secs_f32() * 1000.0);
        let Some(size) = self
            .renderer
            .as_ref()
            .map(|r| [r.config.width, r.config.height])
            .or_else(|| self.boot_renderer.as_ref().map(|b| b.size()))
        else {
            return;
        };
        let gui_frame = self.begin_menu_gui_frame(size);
        let mut batch = HudBatch::for_frame(&gui_frame);
        if onboarding || (console && self.setup.onboarding_pending()) {
            self.draw_setup(&mut batch, "");
        } else if self.failure.is_some() && self.menu.options_open {
            // The setup's settings: the menu's own screens, in the skin it put on.
            self.draw_menu_in(gui_frame, &mut batch);
        } else if let Some(failure) = &self.failure {
            if sunrise_client::platform::registered() {
                self.draw_setup(&mut batch, failure);
            } else {
                self.draw_failure(&mut batch, failure);
            }
        } else if self.setup.starting {
            // Prepared: the setup stays until the menu's own font has come.
            self.draw_setup(&mut batch, "");
        } else if console {
            let atlas = self.gui.as_ref().map_or(&self.boot, |gui| &gui.atlas);
            let logs = sunrise_client::logging::recent_lines();
            sunrise_client::ui_theme::draw_boot(atlas, &mut batch, &logs);
        } else {
            self.draw_menu(&mut batch);
        }
        self.draw_menu_touch_editor(&mut batch, size);
        self.menu.frame_drawn((batch.width, batch.height));
        let yaw = self.panorama_rotation.update(
            self.started.elapsed().as_secs_f32(),
            self.settings.file.double("panoramaScrollSpeed") as f32,
        );
        let diagnostic_prepared = diagnostic_started.elapsed();
        let drawn = if let Some(boot) = &mut self.boot_renderer {
            match boot.render(&batch, yaw, !console && !onboarding) {
                Ok(drawn) => drawn,
                Err(e) => {
                    log::warn!("Sunrise: loading screen frame failed: {e}");
                    false
                }
            }
        } else if let Some(renderer) = &mut self.renderer {
            let mut frame = loading_frame(&batch);
            frame.yaw = yaw;
            match renderer.render(&frame, None) {
                Ok(drawn) => drawn,
                Err(e) => {
                    log::warn!("Sunrise: loading screen frame failed: {e}");
                    false
                }
            }
        } else {
            false
        };
        if drawn && self.gui.is_some() && self.menu.pending.is_none() {
            self.title_drawn = true;
        }
        let diagnostic_spans = if sunrise_client::spans::recording_here() {
            sunrise_client::spans::take_raw()
        } else {
            Vec::new()
        };
        #[cfg(target_os = "android")]
        crate::diagnostics::heartbeat(
            if self.failure.is_some() {
                "setup_failure"
            } else {
                "startup_menu"
            },
            || {
                // While the loading screen draws, the adapter is the boot renderer's: a crash or
                // an ANR here is still reported against the GPU that was being drawn with.
                let info = self
                    .renderer
                    .as_ref()
                    .map(|r| r.info.clone())
                    .or_else(|| self.boot_renderer.as_ref().map(|b| b.info()));
                serde_json::json!({
                    "gpu": info.as_ref().map(|i| &i.name),
                    "backend": info.as_ref().map(|i| format!("{:?}", i.backend)),
                })
            },
        );
        if let Some(renderer) = &mut self.renderer {
            renderer.set_pass_timing(crate::performance::gpu_profile());
            if crate::performance::active() {
                if let Some(elapsed) = diagnostic_elapsed {
                    let cpu = diagnostic_started
                        .elapsed()
                        .saturating_sub(renderer.last_wait)
                        .as_secs_f32()
                        * 1000.0;
                    let prepared = diagnostic_prepared.as_secs_f32() * 1000.0;
                    crate::performance::slow_frame(cpu, &diagnostic_spans);
                    if let Some(mut row) = crate::performance::record(
                        elapsed,
                        cpu,
                        &renderer.gpu_times,
                        [0.0, 0.0, prepared, (cpu - prepared).max(0.0)],
                    ) {
                        row["gpu_passes"] = renderer.diagnostic_pass_times();
                        crate::performance::submit(
                            row,
                            serde_json::json!({"phase":"startup_menu", "gpu":renderer.info.name,
                            "backend":format!("{:?}",renderer.info.backend), "resolution":size}),
                        );
                    }
                }
                renderer.gpu_times.clear();
            }
        }
        if drawn && !self.shown {
            self.shown = true;
            startup::mark("loading_screen.shown");
            log::info!(
                "Sunrise: loading screen shown after {} ms",
                self.started.elapsed().as_millis()
            );
            // The system's starting window stayed over the app until now (StarlingActivity).
            #[cfg(target_os = "android")]
            crate::android::first_frame_shown();
            // Not before the first frame: opening the output takes a moment.
            if self.audio.is_none()
                && self.failure.is_none()
                && let Some(registry) = self.sound_registry.take()
            {
                let registry = registry.join().unwrap_or_default();
                let mut audio = Audio::with_registry(
                    &sunrise_assets::resource_source::ResourceSource::directory(
                        self.vanilla_root.clone(),
                    ),
                    registry,
                );
                audio.master = self.settings.master_volume as f32;
                // As Game::apply_ui_settings: the master volume is the engine's own.
                let mut volumes = self.settings.volumes.map(|gain| gain as f32);
                volumes[0] = 1.0;
                sunrise_client::settings::set_source_volumes(volumes);
                audio.sync_volumes();
                self.audio = Some(audio);
            }
        }
    }
    /// What the app does next (`App::about_to_wait`): nothing yet, or the game, made from the
    /// loaded resources and the world's renderer.
    #[cfg(feature = "client")]
    fn poll_handoff(&mut self) -> Option<Result<Option<crate::game::ClientGame<'static>>>> {
        if self.setup.onboarding_visible() {
            return None;
        }
        // Offscreen there is no boot renderer: the world's is built at the handoff, on the main
        // thread, from the loading renderer's device.
        let threaded = self.boot_renderer.is_some() || self.world_renderer.is_some();
        if threaded && let Err(e) = self.poll_world_renderer() {
            return Some(Err(e));
        }
        // A window in the background has no surface for the game's renderer: the loaded
        // resources wait for it to come back.
        if self.menu.reload_packs || self.suspended || !self.ready_for_handoff() {
            return None;
        }
        // Keep the boot menu responsive while the world tables load. Client
        // model publication needs them even for a start without mods.
        if self.options.as_ref().is_some_and(is_client_start)
            && let Some(Ok(loaded)) = &self.loaded
            && let Some(loader) = &loaded.rest_loader
            && !loader.handle.is_finished()
        {
            return None;
        }
        let renderer = match self.world_renderer.take() {
            Some(WorldRenderer::Built(renderer)) => Some(*renderer),
            building => {
                self.world_renderer = building;
                if threaded && matches!(self.loaded, Some(Ok(_))) {
                    return None;
                }
                None
            }
        };
        Some(match self.loaded.take()? {
            Err(e) => Err(e.into()),
            Ok(loaded) => self.finish(loaded, renderer),
        })
    }
    #[cfg(feature = "client")]
    pub(in crate::game::client_side) fn finish(
        &mut self,
        mut loaded: Loaded,
        // The world's renderer made on the loading screen's device (`begin_world_renderer`);
        // none builds it here.
        built: Option<Renderer>,
    ) -> Result<Option<crate::game::ClientGame<'static>>> {
        let handoff_at = Instant::now();
        let mut options = self.options.take().ok_or("loading already finished")?;
        options.resources = loaded.root.clone();
        // StartupMenu owns world selection until it can hand it to Game.
        options.world = None;
        options.server = None;
        let gui = self.gui.take().ok_or("missing menu bundle")?;
        let client_pack = loaded.client_pack.ok_or("missing client pack")?;
        let client_res = loaded.client_res.ok_or("missing client resource slot")?;
        let window = self.window.clone().ok_or("window closed")?;
        let filtering = self.settings.texture_atlas_settings();
        let renderer_at = Instant::now();
        let renderer_step = startup::step("handoff.renderer");
        // The pick's HDR request as the world's renderer was made for it, with its notes already
        // logged: `begin_world_renderer`'s, or the one this builds.
        let mut pick_hdr = std::mem::take(&mut self.pick_hdr);
        let (renderer, required) = match built {
            Some(mut renderer) => {
                // The window keeps the one surface it has: the boot renderer's, its last frame
                // still on it, else (the window came back without one) a new one.
                let size = window.inner_size();
                match self
                    .boot_renderer
                    .take()
                    .and_then(sunrise_client::gfx::boot::BootRenderer::give_surface)
                {
                    Some(surface) => renderer.adopt_surface(surface, size.width, size.height)?,
                    None => renderer.resume(size.width, size.height)?,
                }
                let required = finish_renderer(
                    &mut renderer,
                    &client_pack,
                    &gui,
                    filtering,
                    (self.settings.vsync, self.settings.sunrise.present_mode),
                )?;
                (renderer, required)
            }
            None => {
                // Keep the loader's device and swap in the real textures in one step.
                if let Some(renderer) = &mut self.renderer {
                    renderer.release_surface();
                }
                startup::time("renderer.world", || {
                    build_renderer(
                        window.clone(),
                        options.offscreen,
                        &client_pack,
                        &gui,
                        self.renderer.as_ref().map_or(
                            sunrise_client::gfx::RendererDevice::New,
                            sunrise_client::gfx::RendererDevice::Reuse,
                        ),
                        loaded.renderer_cpu.take(),
                        self.settings.sunrise.api,
                        self.settings.sunrise.translucent_batching,
                        self.settings.vsync,
                        &self.settings.sunrise,
                        shader_packs::startup_pack_shape(&self.settings, &mut pick_hdr),
                        self.renderer
                            .as_ref()
                            .map(|r| r.display_reading())
                            .unwrap_or_default(),
                        filtering,
                    )
                })?
            }
        };
        drop(renderer_step);
        log::info!(
            "Sunrise: world renderer ready after {} ms",
            self.started.elapsed().as_millis()
        );
        let renderer_ms = renderer_at.elapsed().as_millis();
        // Audio is made on the main thread: the menu's since its first frame, read again from the
        // resource packs' root where they change it, else made now.
        let audio_step = startup::step("handoff.audio");
        let audio = if !options.execution_role.is_client() {
            Audio::silent(&loaded.pack.source)
        } else {
            match self.audio.take() {
                Some(mut audio) => {
                    if options.resources != self.vanilla_root {
                        audio.reload(&loaded.pack.source);
                    }
                    audio
                }
                None => Audio::with_device(&loaded.pack.source, &self.settings.sound_device),
            }
        };
        drop(audio_step);
        startup::time("handoff.language", || {
            // `load_resources` skips the language on this path: publish the menu's pick again with the mods' layers.
            if let Some(code) = self.menu.publish_language_from(&loaded.pack.source) {
                self.settings.language = code.to_string();
            }
        });
        let pack_error = loaded.pack_error.or_else(|| self.pack_error.take());
        // The game borrows its shared resources for the process's lifetime,
        // like the single copy an integrated server would share.
        let res: &'static Arc<Resources> = Box::leak(Box::new(loaded.resources));
        let game_at = Instant::now();
        let game_step = startup::step("handoff.start_game");
        let Some(mut game) = start_client_game(
            res,
            client_res,
            loaded.pack,
            client_pack,
            gui,
            options,
            pack_error,
            audio,
            self.vanilla_root.clone(),
            self.started,
            loaded.rest_loader,
            self.settings.clone(),
            loaded.game_cpu,
            std::mem::take(&mut loaded.client_applies),
            loaded.entity_models,
            Some((window, renderer)),
            None,
            self.serve_integrated,
            self.run_component_harness,
            self.session_verifier.clone(),
            self.profile_resolver,
        )?
        else {
            return Ok(None);
        };
        drop(game_step);
        let game_ms = game_at.elapsed().as_millis();
        game.client.fullscreen = self.fullscreen;
        game.client.panorama_rotation = self.panorama_rotation;
        *game.client.native_shaders.pick_hdr.get_mut() = pick_hdr;
        game.with_here(|game, lp| {
            self.menu.handoff(lp, game);
            game.apply_settings(lp);
            if let Err(error) = required {
                game.selection_reload_failed(lp, &error);
            }
        });
        game.client.previous = Instant::now();
        // Minecraft.onGameLoadFinished: a start that made it this far is clean.
        game.client.settings.file.set(
            "startedCleanly",
            sunrise_client::options_file::V::Bool(true),
        );
        game.client
            .settings
            .save(&sunrise_gameplay_common::game::options_path());
        log::info!(
            "Sunrise: startup handoff {} ms (renderer {} ms, start_game {} ms)",
            handoff_at.elapsed().as_millis(),
            renderer_ms,
            game_ms
        );
        Ok(Some(game))
    }
}

/// The application: the loading screen until the resources are ready, then
/// the game itself, on the same event loop and window.
#[cfg(feature = "client")]
pub(in crate::game) enum App {
    Loading(Box<Loading>),
    Ready(Box<crate::game::ClientGame<'static>>),
}
#[cfg(feature = "client")]
impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        match self {
            App::Loading(loading) => loading.resumed(event_loop),
            App::Ready(game) => game.resumed(event_loop),
        }
    }
    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        match self {
            App::Loading(loading) => loading.window_event(event_loop, id, event),
            App::Ready(game) => game.window_event(event_loop, id, event),
        }
    }
    fn device_event(&mut self, event_loop: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        if let App::Ready(game) = self {
            game.device_event(event_loop, id, event);
        }
    }
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        enum Step {
            Waiting,
            Ready(Box<crate::game::ClientGame<'static>>),
            Done,
            Failed(Box<dyn std::error::Error>),
        }
        let step = match self {
            App::Ready(game) => {
                game.about_to_wait(event_loop);
                return;
            }
            App::Loading(loading) => {
                #[cfg(target_os = "android")]
                if crate::ha_launcher::launcher_next() {
                    event_loop.exit();
                    return;
                }
                loading.about_to_wait(event_loop);
                if loading.error.is_some() {
                    event_loop.exit();
                    return;
                }
                match loading.poll_handoff() {
                    None => Step::Waiting,
                    Some(Ok(Some(game))) => {
                        // Starling: the prepared resources loaded, the files they came from
                        // can go.
                        sunrise_client::preparer::drop_downloads(&loading.vanilla_root);
                        Step::Ready(Box::new(game))
                    }
                    Some(Ok(None)) => Step::Done,
                    Some(Err(e)) => Step::Failed(e),
                }
            }
        };
        match step {
            Step::Waiting => {}
            Step::Ready(game) => *self = App::Ready(game),
            Step::Done => event_loop.exit(),
            Step::Failed(e) => {
                if let App::Loading(loading) = self {
                    if cfg!(target_os = "android") {
                        log::error!("Sunrise: {e}");
                        loading.failure = Some(e.to_string());
                        return;
                    }
                    loading.error = Some(e);
                }
                event_loop.exit();
            }
        }
    }
    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        match self {
            App::Loading(loading) => loading.suspended(),
            App::Ready(game) => game.suspended(event_loop),
        }
    }
    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        if let App::Ready(game) = self {
            game.exiting(event_loop);
        }
    }
}

/// `Minecraft.<init>`: `startedCleanly` left false means the previous start
/// died before `onGameLoadFinished`. Vanilla then leaves fullscreen
/// ("resetting fullscreen mode") so a start that died on the display mode can
/// come back; the resource packs are rolled back only when their load fails
/// (`rollbackResourcePacks`), not here. True when the last start was unclean.
pub fn unclean_start_recovery(settings: &mut Settings) -> bool {
    // Vanilla's field defaults true: only an explicit `false` is an unclean
    // start; an options file that never had the key is not one.
    let unclean = matches!(
        settings.file.get("startedCleanly"),
        Some(sunrise_client::options_file::V::Bool(false))
    );
    if unclean {
        settings.fullscreen = false;
        settings.file.fullscreen_resolution = None;
    }
    unclean
}

use sunrise_gameplay_common::game::native_hooks::game_shutting_down::GameHooks as _;
