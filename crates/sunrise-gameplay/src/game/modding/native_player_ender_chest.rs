//! A server player's ender chest (`Player.getEnderChestInventory`) by slot, for mods that copy
//! or edit it whole (player data sync, `/endersee`), and its menu opened with no block.
use super::commands::items::Slot;
use super::native_menus::PendingMenuOpen;
use crate::game::server_side::players::ServerPlayers;
use mod_api::{InventoryView, OpenMenuError, PlayerDataRefusal, PlayerRef};
use sunrise_core::nbt::Tag;
use sunrise_game_data::text::Text;
use sunrise_gameplay_common::game::api_values::{project_stack, stack_read_metadata};
use sunrise_items::items::ItemStack;
use sunrise_sim::lan::{PlayerRecords, data::component_nbt, menu::Slots};

/// `PlayerEnderChestContainer`'s size.
const SLOTS: usize = 27;

impl crate::game::ServerGame<'_> {
    /// Lend `PlayerEnderChestContainer.getItem` over the live or saved slots.
    pub(in crate::game) fn player_ender_chest(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
        read: &mut dyn for<'a> FnMut(InventoryView<'a>),
    ) -> Option<()> {
        if !self.common.is_logical_server() {
            return None;
        }
        let view = self.player_handle_view(lp, player)?;
        let items: &[Option<ItemStack>] = &view.server().ender_items;
        let stack_at = |slot| items.get(slot as usize)?.as_ref();
        read(InventoryView::new(
            0..SLOTS as u32,
            &|slot| stack_read_metadata(stack_at(slot)?).ok(),
            &|slot, metadata| project_stack(stack_at(slot)?, metadata).ok(),
        ));
        Some(())
    }

    /// `PlayerEnderChestContainer.setItem`, in the player's turn.
    pub(in crate::game) fn player_set_ender_chest_slot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        slot: u32,
        stack: Option<ItemStack>,
    ) -> Result<(), PlayerDataRefusal> {
        if self.common.is_logical_server() && self.suspended_record_mut(lp, player).is_some() {
            if slot as usize >= SLOTS {
                return Err(PlayerDataRefusal::SlotOutOfRange {
                    slot,
                    last: SLOTS as u32 - 1,
                });
            }
            self.journal_player(lp, player.uuid());
            let (_, record) = self
                .suspended_record_mut(lp, player)
                .ok_or(PlayerDataRefusal::Stale)?;
            if record.server.ender_items.len() < SLOTS {
                record.server.ender_items.resize(SLOTS, None);
            }
            record.server.ender_items[slot as usize] = stack.filter(|s| s.count > 0);
            return Ok(());
        }
        let turn = self.native_resident_player_turn(lp, player)?;
        if slot as usize >= SLOTS {
            return Err(PlayerDataRefusal::SlotOutOfRange {
                slot,
                last: SLOTS as u32 - 1,
            });
        }
        let set = turn.run(lp, self, |game, lp| {
            game.journal_player(lp, player.uuid());
            if lp.pl.ender_items.len() < SLOTS {
                lp.pl.ender_items.resize(SLOTS, None);
            }
            game.slot_set(
                lp,
                &Slot::Ender(slot as usize),
                stack.filter(|s| s.count > 0),
            )
        });
        if set == Some(true) {
            Ok(())
        } else {
            Err(PlayerDataRefusal::Stale)
        }
    }

    /// `ServerPlayer.openMenu` of `ChestMenu.threeRows` over the ender chest with no active chest; in the player's own turn it opens at the turn's end.
    pub(in crate::game) fn player_open_ender_chest(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        title: Text,
    ) -> Result<bool, OpenMenuError> {
        if !self.common.is_logical_server() {
            return Err(OpenMenuError::PlayerUnavailable);
        }
        let conn = self
            .online_player_read(lp, player)
            .filter(|g| g.participates_online() && !g.body.death.dead && !g.disconnect_pending)
            .ok_or(OpenMenuError::PlayerUnavailable)?
            .conn;
        if self.menu_click_in_progress(conn) {
            return Ok(false);
        }
        if self.menu_open_waits(lp, conn) {
            self.defer_menu_open(lp, conn, PendingMenuOpen::Ender(player, title));
            return Ok(true);
        }
        Ok(self.request_ender_menu(lp, conn, component_nbt(&title.component())))
    }

    pub(in crate::game::server_side) fn finish_open_ender_chest(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        player: PlayerRef,
        title: Text,
    ) -> Result<bool, OpenMenuError> {
        self.online_player_read(lp, player)
            .filter(|g| {
                g.conn == conn
                    && g.participates_online()
                    && !g.body.death.dead
                    && !g.disconnect_pending
            })
            .ok_or(OpenMenuError::PlayerUnavailable)?;
        Ok(self.request_ender_menu(lp, conn, component_nbt(&title.component())))
    }

    fn request_ender_menu(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        title: Tag,
    ) -> bool {
        if self.server.players.actor_conn() == Some(conn) {
            lp.pl.out.ender_menus.push(title);
            return true;
        }
        if let Some(suspension) = self.server.players.suspension_of_conn(conn)
            && let Some(record) = self.server.players.record_mut(suspension.member)
        {
            record.server.out.ender_menus.push(title);
            return true;
        }
        self.open_ender_menu(lp, conn, title)
    }

    /// Open the ender chest menus queued during guest `conn`'s turn in the order requested.
    pub(in crate::game::server_side) fn open_turn_ender_menus(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        menus: Vec<Tag>,
    ) {
        for title in menus {
            self.open_ender_menu(lp, conn, title);
        }
    }

    /// Opens the ender chest menu for guest `conn` out of every turn: the mods may cancel it,
    /// the menu they had open closes as `ServerPlayer.openMenu` closes it, and the slots are
    /// the guest's own 27 (`Slots::Ender`, no block), which the game's container clicks move.
    fn open_ender_menu(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        title: Tag,
    ) -> bool {
        self.in_menu_owner_level(lp, conn, |game, lp| {
            game.install_ender_menu(lp, conn, title)
        })
        .unwrap_or(false)
    }

    fn install_ender_menu(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        title: Tag,
    ) -> bool {
        const MENU: &str = "minecraft:generic_9x3";
        if self
            .command_guest_read(lp, conn)
            .is_none_or(|g| g.body.death.dead)
            || self.guest_may_open(lp, conn, MENU, None) != Some(true)
        {
            return false;
        }
        self.guest_replace_menu(lp, conn, true, |game, lp| {
            let Some(host) = game.server.lan.as_mut() else {
                return false;
            };
            let mut players =
                ServerPlayers::new(&mut game.server.players, &mut lp.common.pl, &mut lp.pl);
            let Some(key) = host.hub.guest(conn).map(|g| g.player) else {
                return false;
            };
            let mut items = players
                .view(key)
                .expect("a listed guest row has a reachable player record")
                .ender
                .to_vec();
            items.resize(SLOTS, None);
            let opened = host
                .hub
                .open_menu_window(
                    &lp.common.lv.world,
                    conn,
                    MENU,
                    title,
                    None,
                    Slots::Ender,
                    items,
                    None,
                    &mut players,
                )
                .is_some();
            if opened {
                game.player_menu_opening(lp, conn);
            }
            opened
        })
    }
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
