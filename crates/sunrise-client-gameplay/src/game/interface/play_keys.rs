//! A key press while a world is open (`KeyboardHandler.keyPress` and the gameplay mappings).
use super::*;
use sunrise_client::keybinds::VanillaMappingSlot;

pub(in crate::game) const GUI_KEYS: [&str; 5] = [
    "key.toggleGui",
    "key.advancements",
    "key.socialInteractions",
    "key.chat",
    "key.command",
];

impl crate::game::ClientGame<'_> {
    /// `new InventoryScreen(player)`: the player's inventory, or in creative
    /// mode the creative inventory `InventoryScreen.init` swaps in.
    pub fn open_player_inventory(&mut self, lp: &mut crate::game::ClientTurn) {
        if self.instabuild(lp) {
            self.set_screen(lp, Screen::Creative);
            self.refresh_creative_tabs(lp);
            self.client.creative_screen.0.reopen();
            self.refresh_saved_hotbars();
        } else {
            self.set_screen(lp, Screen::Inventory);
        }
        self.capture(lp, false);
    }
    /// A key press while a world is open (keyboard or control socket). `key`
    /// is the vanilla default the pressed mapping translates to, `raw` the
    /// physical key as pressed (the same where the caller had no window key).
    /// The input dispatcher runs a receiving screen's key actions separately.
    pub fn key_pressed(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: KeyCode,
        raw: KeyCode,
    ) -> Result<()> {
        // Scripted presses and controller presses are delivered to the same mappings
        // as window input; direct screen keys remain immediate.
        if !self.mod_mappings_screen_open() {
            let key = if key == KeyCode::Enter {
                KeyCode::KeyT
            } else {
                key
            };
            if let Some(slot) = VanillaMappingSlot::by_default_key(key)
                && Self::tick_mapping(slot.definition().0)
            {
                if slot.definition().0 == "key.drop" && self.has_control_down() {
                    self.client.drop_stack_queued = true;
                }
                self.client.vanilla_mappings.click(slot);
                return Ok(());
            }
        }
        self.immediate_key_pressed(lp, key, raw)
    }

    pub(in crate::game::client_side) fn tick_mapping(name: &str) -> bool {
        matches!(
            name,
            "key.togglePerspective"
                | "key.smoothCamera"
                | "key.toggleSpectatorShaderEffects"
                | "key.inventory"
                | "key.quickActions"
                | "key.swapOffhand"
                | "key.drop"
        ) || GUI_KEYS.contains(&name)
            || name.starts_with("key.hotbar.")
    }

    pub(in crate::game::client_side) fn immediate_key_pressed(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: KeyCode,
        raw: KeyCode,
    ) -> Result<()> {
        // `CreativeModeInventoryScreen.keyPressed` clears `ignoreTextInput` on
        // every key, before it decides anything.
        self.client.creative_ignore_text = false;
        if lp.common.pl.sleeping.is_some()
            && self.client.screen == Screen::Playing
            && !matches!(
                key,
                KeyCode::F1 | KeyCode::F2 | KeyCode::F11 | KeyCode::KeyT | KeyCode::Slash
            )
        {
            if matches!(key, KeyCode::Escape | KeyCode::ShiftLeft) {
                self.remote_stop_sleeping(lp);
            }
            return Ok(());
        }
        if sunrise_client::keybinds::key_name(key)
            .is_some_and(|name| self.shader_pack_key_press(lp, name))
        {
            return Ok(());
        }
        // Escape cancels a press on the item panel; one that is a drag takes
        // the Escape, and the screen stays open.
        if key == KeyCode::Escape && self.mod_browser_drag_escape() {
            return Ok(());
        }
        if key == KeyCode::Escape && self.mod_browser_back(lp) {
            return Ok(());
        }
        match key {
            KeyCode::Escape => match self.client.screen {
                Screen::Options => {
                    self.options_key(lp, KeyCode::Escape, None)?;
                }
                Screen::Playing => {
                    self.client.pause_focus = None;
                    self.set_screen(lp, Screen::Paused);
                    self.client.pause_menu = true;
                    self.capture(lp, false);
                }
                Screen::Creative => {
                    self.clear_screen_focus();
                    self.mod_browser_closed();
                    lp.common.pl.carried = None;
                    self.set_screen_with(lp, Screen::Playing, |g, lp| g.close_creative_menu(lp));
                    self.capture(lp, true);
                }
                Screen::Paused | Screen::Inventory => {
                    // RecipeBookComponent.keyPressed: a narrow window's open
                    // book takes Escape to close itself, not the screen.
                    if self.client.screen == Screen::Inventory && self.recipe_book_escape(lp) {
                        return Ok(());
                    }
                    // AbstractContainerScreen.onClose closes the menu (on a server, with
                    // a ServerboundContainerClosePacket); PauseScreen.onClose only
                    // swaps the screen.
                    if self.client.screen == Screen::Inventory {
                        self.close_container_client(lp);
                    } else {
                        self.clear_screen_focus();
                    }
                    self.client.pause_focus = None;
                    self.set_screen(lp, Screen::Playing);
                    self.client.pause_menu = true;
                    self.capture(lp, true);
                }
                Screen::GameModeSwitcher => self.close_gamemode_switcher(lp, false),
                Screen::Dead => {
                    if self.client.chat_ui.death_confirm.is_some() {
                        self.death_confirm_answer(lp, false)?;
                    }
                }
                Screen::Stats | Screen::Friends => self.set_screen(lp, Screen::Paused),
                Screen::Social => self.close_social(lp),
                Screen::ServerLinks => self.set_screen(lp, Screen::Paused),
                // ConfirmScreen.keyPressed: Escape answers no; both return to
                // the Server Links screen they came from.
                Screen::ConfirmLink => self.close_confirm_link(lp),
                Screen::DemoIntro => self.close_demo_intro(lp),
                Screen::DialogWarning => self.set_screen(lp, Screen::ServerLinks),
                Screen::Advancements => self.close_advancements(lp),
                Screen::WorldOptions => self.world_options_escape(lp),
                Screen::CommandBlock => self.close_command_block(lp),
                Screen::BlockEditor => self.close_block_editor(lp),
                Screen::Chat => self.close_chat(lp, chat::ChatExit::Intentional),
                Screen::Win => self.close_win_screen(lp)?,
                Screen::DebugOptions => self.close_debug_options(lp),
                Screen::Mod => self.close_mod_screen(lp),
            },
            KeyCode::F11 => self.toggle_fullscreen(lp),
            KeyCode::KeyE
                if self.client.screen == Screen::Creative
                    && self.client.creative_screen.0.tab().search => {}
            KeyCode::KeyE => match self.client.screen {
                Screen::Creative | Screen::Inventory => self.close_inventory_key(lp),
                _ => {}
            },
            _ if self.client.screen == Screen::Paused && self.client.pause_menu => {
                let _ = self.pause_key(lp, key)?;
            }
            _ if self.client.screen == Screen::Dead => {
                let _ = self.death_key(lp, key)?;
            }
            _ if self.client.screen == Screen::Stats => {
                let _ = self.stats_key(lp, raw);
            }
            _ => {}
        }
        Ok(())
    }
    /// Minecraft.handleKeybinds and Gui.handleKeybinds, in their polling order.
    /// Opening a screen releases the live mappings, including clicks not yet reached.
    pub fn handle_play_keybinds(&mut self, lp: &mut crate::game::ClientTurn) {
        while self.consume_mapping_click("key.togglePerspective") {
            self.cycle_camera(lp);
        }
        while self.consume_mapping_click("key.smoothCamera") {
            self.smooth_camera_action();
        }
        for name in GUI_KEYS {
            if name == "key.command" && self.mod_mappings_screen_open() {
                break;
            }
            while self.consume_mapping_click(name) {
                match name {
                    "key.toggleGui" => self.toggle_hide_gui(),
                    "key.advancements" => self.open_advancements(lp, false),
                    "key.socialInteractions" if self.is_multiplayer_server() => {
                        self.hide_social_tutorial();
                        self.open_social(lp, false);
                    }
                    "key.socialInteractions" => {
                        let message = sunrise_game_data::text::Text::translate(
                            "multiplayer.socialInteractions.not_available",
                            &[],
                        );
                        self.client.titles.set_overlay(message.clone(), false);
                        self.say_system_now(&message);
                    }
                    "key.chat" => self.open_chat_method(lp, ""),
                    "key.command" => self.open_chat_method(lp, "/"),
                    _ => unreachable!("listed GUI key"),
                }
            }
        }
        while self.consume_mapping_click("key.toggleSpectatorShaderEffects") {
            self.toggle_spectator_post_effect();
        }
        self.select_queued_hotbar(lp);
        while self.consume_mapping_click("key.inventory") {
            self.open_inventory_key_action(lp);
        }
        while self.consume_mapping_click("key.quickActions") {
            self.open_quick_actions(lp);
        }
        while self.consume_mapping_click("key.swapOffhand") {
            if !self.own_player_is_spectator(lp) && self.client.remote.is_some() {
                self.remote_swap_hands(lp);
            }
        }
        while self.consume_mapping_click("key.drop") {
            let all = self.has_control_down() || std::mem::take(&mut self.client.drop_stack_queued);
            if !self.own_player_is_spectator(lp) && self.client.remote.is_some() {
                self.remote_drop(lp, all);
            }
        }
    }

    /// The inventory key either asks the vehicle's server menu or opens the local inventory.
    pub(in crate::game::client_side) fn open_inventory_key_action(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        if self.in_portal_transition() {
            return;
        }
        if self.client.remote.is_some()
            && (self.riding_mount_with_menu(lp)
                || self
                    .local_vehicle()
                    .and_then(|id| self.client.replicas.key_by_wire_i32(id as i32))
                    .is_some_and(|key| self.common.riding_chest_boat(&lp.common, key)))
        {
            self.remote_request_mount_inventory(lp);
        } else if self.client.remote.is_some() || !self.common.spectator(&lp.common) {
            if self.client.tutorial.open_inventory() {
                self.persist_tutorial_step();
            }
            self.client.recipe_ui.0.reset_screen();
            lp.common.pl.craft_size = 2;
            self.open_player_inventory(lp);
        }
    }
}

use sunrise_gameplay_common::game::game_mode_common::GameModeCommonGameExt1 as _;

use sunrise_gameplay_common::game::integrated_common::IntegratedCommonGameExt1 as _;
