//! Opening and closing a local world from the client: the title screen's actions, entering a
//! world on the server thread, and saving and leaving it on exit.
use super::*;
use sunrise_sim::save::level_mods;

impl crate::game::ClientGame<'_> {
    /// `onAbort`: the confirm screen's Back or Escape reopens the Data
    /// Packs screen with the selection it had.
    pub(in crate::game::client_side) fn reopen_data_packs(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> Result<()> {
        let action = self
            .client
            .title
            .0
            .as_mut()
            .and_then(|t| t.reopen_data_packs_action());
        if let Some(action) = action {
            self.title_action(lp, action)?;
        }
        Ok(())
    }

    /// What the title screen asked for, from a click or Enter.
    pub fn title_action(&mut self, lp: &mut crate::game::ClientTurn, action: Action) -> Result<()> {
        match action {
            Action::Quit => self.begin_closing_save(lp, true)?,
            Action::Launcher => {
                #[cfg(target_os = "android")]
                crate::ha_launcher::back_to_launcher();
                self.begin_closing_save(lp, true)?;
            }
            Action::Options => self.open_options(lp, true),
            Action::Accessibility => {
                self.open_options_at(lp, true, sunrise_client::options_ui::Page::Accessibility)
            }
            Action::Language => {
                self.open_options_at(lp, true, sunrise_client::options_ui::Page::Language)
            }
            Action::Sounds => {
                self.open_options_at(lp, true, sunrise_client::options_ui::Page::Sound)
            }
            Action::Credits => {
                self.open_options_at(lp, true, sunrise_client::options_ui::Page::Credits)
            }
            Action::Mods => self.open_options_at(lp, true, sunrise_client::options_ui::Page::Mods),
            Action::OpenUri(uri) => packs::open_uri(&uri),
            Action::CopyText(text) => {
                use sunrise_client::clipboard::Clipboard;
                self.client.clipboard.0.set(&text);
            }
            Action::Play { folder } => self.open_world(lp, &folder, None, None, false, None)?,
            Action::Create {
                folder,
                name,
                seed,
                creative,
                options,
            } => self.open_world(lp, &folder, Some(&name), seed, creative, Some(&options))?,
            Action::Connect {
                address,
                name,
                lan,
                realm,
            } => self.connect_server_with_options(
                lp,
                &address,
                &self.common.options.player_name(),
                None,
                lan,
                realm,
                name.as_deref(),
            )?,
            Action::DataPacks { dir, selected } => {
                self.clear_device_keys();
                self.set_screen(lp, Screen::Options);
                self.client.options_from_title = true;
                let resources = self.common.vanilla_root();
                let additional = self
                    .discover_mod_packs(lp, mod_api::PackType::ServerData)
                    .into_iter()
                    .filter_map(|pack| {
                        crate::game::client_side::pack_discovery_client::selection_with_icon(
                            &pack.meta,
                        )
                    })
                    .collect();
                self.client
                    .chat_ui
                    .options
                    .open_data_packs(dir, selected, resources, additional);
            }
            Action::None => {}
        }
        Ok(())
    }

    /// Enter a local world from the client: it runs on the client's server thread.
    pub(in crate::game::client_side) fn open_world(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        folder: &str,
        name: Option<&str>,
        seed: Option<i64>,
        creative: bool,
        create: Option<&sunrise_sim::world_options::WorldOptions>,
    ) -> Result<()> {
        // openWorldLoadLevelData: an existing world whose level data does not read opens
        // RecoverWorldDataScreen instead.
        if create.is_none()
            && let Some(title) = self.client.title.0.as_mut()
            && title.open_recover(folder)
        {
            return Ok(());
        }
        // A world plays with the mods it was made with (world_content.rs): another set starts the
        // game again with it; a new world takes the set running now.
        if create.is_none() {
            match world_content::entry(folder) {
                // The next start the player makes loads this set: no restart to come back.
                world_content::Entry::Open => world_content::remember_running(),
                world_content::Entry::Restart(set) => {
                    log::info!(
                        "Sunrise: {folder} plays with mods {set:?}, not the {:?} running: starting again",
                        world_content::running()
                    );
                    world_content::request_restart(
                        folder,
                        &set,
                        world_content::Created {
                            name: name.unwrap_or(folder).to_owned(),
                            seed,
                            creative,
                            options: Default::default(),
                        },
                    )?;
                    world_content::restart();
                    return Ok(());
                }
                world_content::Entry::Missing(missing) => {
                    // Not opened (a save would turn their blocks into air): the title says why.
                    let message = format!(
                        "This world plays with {}, which did not load. Put it back in the mods \
                         folder or turn it on in Options > Mods, then open the world again.",
                        world_content::names(&missing)
                    );
                    log::warn!("Sunrise: {folder}: {message}");
                    let saves = std::env::current_dir()?.join("saves");
                    let title = self.client.title.0.get_or_insert_with(|| {
                        Title::new(
                            saves,
                            &self.common.options.resources,
                            &self.client.gui.splashes,
                        )
                    });
                    title.mode = sunrise_client::title::Mode::Error {
                        message,
                        alert: None,
                        return_to: Box::new(sunrise_client::title::Mode::Main),
                    };
                    return Ok(());
                }
            }
        } else {
            // Made with other mods than the ones running: the game starts again with them and
            // creates it then (once: a second time they did not load, and the title says so).
            let running = world_content::running();
            let chosen = create
                .and_then(|o| o.mods.as_ref())
                .filter(|chosen| **chosen != running);
            let again = world_content::next_start().is_some_and(|n| n.world == folder);
            let missing: std::collections::BTreeSet<String> = chosen
                .map(|chosen| chosen.difference(&running).cloned().collect())
                .unwrap_or_default();
            if let Some(chosen) = chosen
                && (!again || !missing.is_empty())
            {
                if !again {
                    log::info!(
                        "Sunrise: {folder} is made with mods {chosen:?}, not the {running:?} \
                         running: starting again"
                    );
                    let created = world_content::Created {
                        name: name.unwrap_or(folder).to_owned(),
                        seed,
                        creative,
                        options: create.cloned().unwrap_or_default(),
                    };
                    world_content::request_create(folder, chosen, &created)?;
                    world_content::restart();
                    return Ok(());
                }
                let message = format!(
                    "This world was to be made with {}, which did not load. Look at it in \
                     Options > Mods, then create the world again.",
                    world_content::names(&missing)
                );
                log::warn!("Sunrise: {folder}: {message}");
                let saves = std::env::current_dir()?.join("saves");
                let title = self.client.title.0.get_or_insert_with(|| {
                    Title::new(
                        saves,
                        &self.common.options.resources,
                        &self.client.gui.splashes,
                    )
                });
                title.mode = sunrise_client::title::Mode::Error {
                    message,
                    alert: None,
                    return_to: Box::new(sunrise_client::title::Mode::Main),
                };
                return Ok(());
            }
            self.client.content_record = Some(folder.to_owned());
            world_content::remember_running();
        }
        sunrise_gameplay_common::game::world_preload::world_data_used();
        if self.defer_world_entry(
            lp,
            PendingWorldEntry::Local {
                folder: folder.to_owned(),
                name: name.map(str::to_owned),
                seed,
                creative,
                create: create.cloned().map(Box::new),
            },
        )? {
            return Ok(());
        }
        // A world saved with mods that are not loaded now asks first (#3856), unless the player
        // already chose to open it anyway; the question reads the world and writes nothing.
        if create.is_none() {
            let dir = std::env::current_dir()?.join("saves").join(folder);
            if !level_mods::is_confirmed(&dir) {
                let missing = self.ask_missing_mods(lp, &dir);
                if !missing.is_empty() {
                    if let Some(title) = self.client.title.0.as_mut() {
                        title.ask_missing_mods(folder, missing);
                        return Ok(());
                    }
                    for m in &missing {
                        log::warn!("Sunrise: {}", level_mods::describe(m));
                    }
                }
            }
        }
        self.common.join_world_rest()?;
        // Create World's data packs, in the world before it opens.
        if let Some(dir) = create.and_then(|o| o.pack_dir.as_deref()) {
            let world = std::env::current_dir()?.join("saves").join(folder);
            let packs = create.map_or(&[][..], |o| &o.data_packs[..]);
            if let Err(e) = sunrise_level::datapack::install(dir, &world, packs) {
                log::warn!("Sunrise: data packs for {folder}: {e}");
            }
            let _ = std::fs::remove_dir_all(dir);
        }
        // The world's pack selection (`DataPackConfig`), for the pack stack
        // to read: the picked packs on, the feature packs left out off.
        // Only when `install` did not run (no Data Packs screen opened): it
        // writes the file itself, and its `disabled` must not be lost.
        if let Some(o) = create.filter(|o| o.pack_dir.is_none()) {
            let world = std::env::current_dir()?.join("saves").join(folder);
            if let Err(e) = std::fs::create_dir_all(&world) {
                log::warn!("Sunrise: data packs for {folder}: {}: {e}", world.display());
            } else {
                let disabled: Vec<String> =
                    sunrise_level::datapack::feature_packs(&self.common.vanilla_root())
                        .into_iter()
                        .map(|p| p.id)
                        .filter(|id| !o.data_packs.contains(id))
                        .collect();
                let json = serde_json::json!({"enabled": o.data_packs, "disabled": disabled});
                let file = world.join("datapacks.json");
                if let Err(e) = std::fs::write(&file, json.to_string()) {
                    log::warn!("Sunrise: data packs for {folder}: {}: {e}", file.display());
                }
            }
        }
        // A new world opened without the Create screen still gets the game folder's packs.
        if create.is_none() {
            let game_dir = std::env::current_dir()?;
            let world = game_dir.join("saves").join(folder);
            if let Err(e) = sunrise_level::datapack::install_new_world_packs(&game_dir, &world) {
                log::warn!("Sunrise: data packs for {folder}: {e}");
            }
        }
        // IntegratedServer.initServer's line, which other launchers read in `latest.log` to
        // offer the world again.
        sunrise_level::logging::write_as(
            "Server thread",
            log::Level::Info,
            &format!(
                "Starting integrated minecraft server version {}",
                sunrise_core::VANILLA_VERSION
            ),
        );
        self.open_integrated(lp, folder, name, seed, creative, create)
    }

    /// Leaving the game with a world open (window closed, Quit, `quit`):
    /// menu items go back (Player.closeContainer), then the world is saved,
    /// once.
    #[sunrise_mod_api_macros::replaceable]
    pub(in crate::game::client_side) fn finish_perf(&mut self) {
        let s = &self.client.settings;
        let settings = sunrise_telemetry::payload::Settings {
            render_distance: s.render_distance.clamp(0, 255) as u8,
            simulation_distance: s.simulation_distance.clamp(0, 255) as u8,
            // 260 is the slider's "unlimited".
            max_fps: if s.max_fps >= 260 {
                0
            } else {
                s.max_fps.min(u32::from(u16::MAX)) as u16
            },
            vsync: s.vsync,
            fullscreen: s.fullscreen,
            graphics: s.graphics_preset.clone(),
        };
        // Again now: on Wayland the window is on a screen only once it has been shown.
        if let Some(window) = &self.client.window.0 {
            sunrise_client::telemetry::note_display(window);
        }
        self.client
            .perf
            .finish(&sunrise_level::logging::game_home(), settings);
    }

    pub fn save_for_exit(&mut self, lp: &mut crate::game::ClientTurn) -> Result<()> {
        // Native application termination can bypass CloseRequested. Finish any
        // save screen synchronously here, before the process can go away.
        while self.client.pending_save.0.is_some() {
            self.poll_closing_save(lp)?;
            if self.client.pending_save.0.is_some() {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        // A repro recording is finished and bundled before the process may go away.
        self.repro_on_exit(lp);
        self.finish_perf();
        self.connection_left(sunrise_hooks::connection::Left::Quit);
        if self.client.saved_for_exit {
            return Ok(());
        }
        self.client_logging_out(lp);
        if self.client.title.0.is_some() {
            self.client.saved_for_exit = true;
            return Ok(());
        }
        // Native application termination can bypass the close request, so make the same
        // client-side worker abort explicit before the game-owned streaming state is dropped.
        self.client.streaming.abort_generation();
        if let Some(server) = self.client.integrated.take() {
            // The server thread saves the world.
            server.stop()?;
            self.client.saved_for_exit = true;
            return Ok(());
        }
        if let Some(mut remote) = self.client.remote.take() {
            // Minecraft.disconnect closes the connection, so the host sees a clean leave.
            remote.session.disconnect();
            self.client.saved_for_exit = true;
            return Ok(());
        }
        self.client.saved_for_exit = true;
        Ok(())
    }

    pub(in crate::game::client_side) fn close_world(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> Result<()> {
        self.client.destroying.clear();
        self.set_client_mining(lp, None);
        // Pause-menu and death-screen exits use the normal world-close action.
        // A recording cannot cross into another world, and a replay feeding the
        // title screen is nonsense.
        self.repro_world_closed(lp);
        self.clear_waypoints();
        sunrise_level::environment::Environment::set_level_attributes(
            Vec::new(),
            Default::default(),
        );
        self.client.post_effects.clear();
        self.clear_spectated_entity_post_effect();
        // Mod screens' living scenes go with the world their entities were copied from.
        self.client.live_scenes.0.get_mut().clear();
        if self.external_server() {
            return self.leave_server(lp, None);
        }
        self.begin_closing_save(lp, false)
    }
}

use sunrise_gameplay_common::game::native_hooks::mod_mismatch::GameHooks as _;

use sunrise_gameplay_common::game::pack_finders_common::CommonGameExt1 as _;
