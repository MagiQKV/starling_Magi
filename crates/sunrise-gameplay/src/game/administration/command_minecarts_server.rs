//! Server-side `MinecartCommandBlock` execution, synced output, and edit packet handling.
use super::{commands::execute::Source, commands_common::Target};
use sunrise_game_data::text::Text;
use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
use sunrise_protocol::packets::play;

impl crate::game::ServerGame<'_> {
    /// `MinecartCommandBase.onUpdated`: copy command and last output into synched data.
    pub(in crate::game::server_side) fn cart_command_updated(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) {
        let Some(key) =
            sunrise_gameplay_common::game::commands_common::entity_key_of(&lp.common.lv.store, id)
        else {
            return;
        };
        self.common.edit_command_cart(&mut lp.common, key, |c| {
            c.synced_command.clone_from(&c.command.command);
            c.sync_command_output();
        });
        self.sync_cart_slots(lp, key);
    }

    /// `BaseCommandBlock.performCommand` for the cart: false when it already ran this game tick.
    pub fn perform_cart_command(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) -> bool {
        let game_time = self.level_data.game_time;
        let rules_work = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::COMMAND_BLOCKS_WORK);
        let here = self.installed_level_id(lp);
        let Some(key) =
            sunrise_gameplay_common::game::commands_common::entity_key_of(&lp.common.lv.store, id)
        else {
            return false;
        };
        let Some(at) = lp.common.lv.store.base(key).map(|base| base.position()) else {
            return false;
        };
        let Some(prepared) = self.common.edit_command_cart(&mut lp.common, key, |c| {
            use std::ops::ControlFlow::{Break, Continue};
            if c.command.last_execution == game_time {
                return Break(false);
            }
            if c.command.command.eq_ignore_ascii_case("Searge") {
                c.command.last_output = Some(Text::literal("#itzlipofutzli"));
                c.command.success_count = 1;
                return Break(true);
            }
            c.command.success_count = 0;
            let command = c.command.command.clone();
            if !rules_work || command.is_empty() {
                return Continue(None);
            }
            c.command.last_output = None;
            // MinecartCommandBase.createCommandSourceStack: cart position/rotation at game master level.
            let source = Source {
                entity: Some(Target::Cart(id)),
                pos: [at.x, at.y, at.z],
                rot: [c.yaw, 0.0],
                eyes: false,
                silent: false,
                store: None,
                level: here,
                origin: here,
                origin_player: false,
                native_output: None,
                teleport_level: None,
                block: None,
                cart: Some(id),
            };
            Continue(Some((command, source)))
        }) else {
            return false;
        };
        let command = match prepared {
            std::ops::ControlFlow::Break(done) => return done,
            std::ops::ControlFlow::Continue(command) => command,
        };
        if let Some((command, source)) = command {
            let successes = self.run_as_game_master(lp, &command, source);
            self.common
                .edit_command_cart(&mut lp.common, key, |c| c.command.success_count = successes);
        }
        self.common.edit_command_cart(&mut lp.common, key, |c| {
            c.command.last_execution = if c.command.update_last_execution {
                game_time
            } else {
                -1
            };
        });
        true
    }

    /// `CloseableCommandBlockSource.sendSystemMessage` for the cart.
    pub(in crate::game::server_side) fn cart_command_output(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        format: impl FnOnce(Text) -> Text,
    ) {
        let Some(key) =
            sunrise_gameplay_common::game::commands_common::entity_key_of(&lp.common.lv.store, id)
        else {
            return;
        };
        let updated = self.common.edit_command_cart(&mut lp.common, key, |c| {
            if !c.command.track_output {
                return false;
            }
            let time = chrono::Local::now().format("[%H:%M:%S] ").to_string();
            c.command.last_output = Some(format(Text::literal(time)));
            true
        });
        if updated == Some(true) {
            self.cart_command_updated(lp, id);
        }
    }

    /// `CommandSourceStack.sendSuccess` for a command minecart.
    pub(in crate::game::server_side) fn cart_command_success(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        message: Text,
    ) {
        if self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::SEND_COMMAND_FEEDBACK)
        {
            self.cart_command_output(lp, id, |timestamp| timestamp.append(message));
        }
    }

    /// `ServerGamePacketListenerImpl.handleSetCommandMinecart` for a guest.
    pub(in crate::game::server_side) fn lan_set_command_minecart(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        p: play::SetCommandMinecart,
    ) {
        let Some(g) = self.command_guest_read(lp, conn) else {
            return;
        };
        let allowed = g.mode.abilities.instabuild && g.mode.permission >= 2;
        self.as_player_messaged(lp, conn, |game, lp| {
            if allowed {
                game.apply_cart_command(lp, p.entity as u32, p.command, p.track_output);
            } else {
                game.server_system_message(lp, Text::translate("advMode.notAllowed", &[]));
            }
        });
    }

    /// What `handleSetCommandMinecart` does once the player may edit the cart.
    pub(in crate::game::server_side) fn apply_cart_command(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        command: String,
        track_output: bool,
    ) {
        let enabled = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::COMMAND_BLOCKS_WORK);
        let Some(key) =
            sunrise_gameplay_common::game::commands_common::entity_key_of(&lp.common.lv.store, id)
        else {
            return;
        };
        if self
            .common
            .edit_command_cart(&mut lp.common, key, |c| {
                c.command.set_command(&command);
                c.command.track_output = track_output;
                if !track_output {
                    c.command.last_output = None;
                }
            })
            .is_none()
        {
            return;
        }
        if enabled {
            self.cart_command_updated(lp, id);
        }
        if !command.is_empty() {
            let key = if enabled {
                "advMode.setCommand.success"
            } else {
                "advMode.setCommand.disabled"
            };
            self.server_system_message(lp, Text::translate(key, &[Text::literal(command)]));
        }
    }
}
