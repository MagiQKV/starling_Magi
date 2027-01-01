use super::Screen;
use sunrise_client::chat::{ChatAbilities, ChatVisibility};
use sunrise_command::args::GameMode;
use sunrise_gameplay_common::game::game_mode_common::inventory_after_infinite_materials;

impl crate::game::ClientGame<'_> {
    /// `Minecraft.computeChatAbilities` from the Chat option.
    pub(in crate::game) fn chat_abilities(&self) -> ChatAbilities {
        ChatAbilities::new(ChatVisibility::from_option(
            self.client.settings.chat_visibility,
        ))
    }
    /// `MultiPlayerGameMode.setLocalMode(GameType)`: updates only the local mode and `Abilities`.
    pub fn set_local_mode(&mut self, lp: &mut crate::game::ClientTurn, mode: GameMode) {
        if mode != lp.common.pl.mode {
            lp.common.pl.previous_mode = Some(lp.common.pl.mode);
        }
        lp.common.pl.mode = mode;
        self.update_world_options_personal_mode(mode.id());
        if let (Some(r), Some((flying, flying_speed))) = (
            self.client.remote.as_ref(),
            lp.common
                .pl
                .player
                .as_ref()
                .map(|p| (p.flying, p.flying_speed)),
        ) {
            r.sync_body_flight(lp, flying, flying_speed);
        }
        self.finish_local_mode_update(lp, mode);
    }
    /// `MultiPlayerGameMode.setLocalMode(GameType, @Nullable GameType)` for `Login` and `Respawn`.
    pub(in crate::game::client_side) fn set_local_mode_with_previous(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        mode: GameMode,
        previous: Option<GameMode>,
    ) {
        lp.common.pl.mode = mode;
        lp.common.pl.previous_mode = previous;
        self.finish_local_mode_update(lp, mode);
    }
    pub(in crate::game::client_side) fn finish_local_mode_update(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        mode: GameMode,
    ) {
        let r = self
            .client
            .remote
            .as_mut()
            .expect("set_local_mode requires a remote client");
        lp.common.pl.creative = r.update_local_mode_abilities(lp, mode.id());
        self.apply_remote_abilities(lp);
        let local_spectator = self.common.spectator(&lp.common);
        if let Some(player) = lp.common.pl.player.as_mut() {
            player.local_spectator = local_spectator;
        }
    }
    /// Whether `Screen::Inventory` currently shows the player's own `InventoryScreen`
    /// rather than a container, crafting table, workstation, mount, or server/mod menu.
    pub fn is_player_inventory_screen(&self, lp: &crate::game::ClientTurn) -> bool {
        self.client.screen == Screen::Inventory
            && lp.common.pl.container.is_none()
            && lp.common.pl.station.is_none()
            && lp.common.pl.craft_size == 2
            && !self.mount_active()
            && self.client.mod_screen.0.is_none()
            && self.remote_menu_type().is_none()
    }
    /// Reconcile an open player inventory on its screen tick (`InventoryScreen.containerTick`
    /// and `CreativeModeInventoryScreen.containerTick`) against live `instabuild`, keeping
    /// the shared cursor (`carried`) stack across the switch.
    pub(in crate::game::client_side) fn tick_inventory_screen(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        if lp.common.pl.player.is_none() {
            return;
        }
        let next = inventory_after_infinite_materials(
            self.client.screen,
            self.is_player_inventory_screen(lp),
            self.instabuild(lp),
        );
        if next == self.client.screen {
            return;
        }
        match next {
            Screen::Creative => {
                self.set_screen(lp, Screen::Creative);
                if self.client.screen == Screen::Creative {
                    self.refresh_creative_tabs(lp);
                    self.client.creative_screen.0.reopen();
                    self.refresh_saved_hotbars();
                }
            }
            Screen::Inventory => {
                self.set_screen(lp, Screen::Inventory);
            }
            _ => {}
        }
    }
}

use sunrise_gameplay_common::game::game_mode_common::GameModeCommonGameExt1 as _;
