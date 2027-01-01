//! A LAN guest's menu owners and open publications, kept on its `ServerPlayer` record.
use std::collections::VecDeque;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use super::{lan_crafting::GuestCrafting, native_menus::PendingMenuOpen};
use crate::game::server_side::{
    ServerPlayer,
    players::{Players, ServerPlayers},
    transactions_server::window_guard,
};
use sunrise_sim::lan::PlayerRecords as _;

use sunrise_gameplay_common::game::{
    lan_menu_data::{ClickReply, GuestMerchant, GuestStation, MenuClickReply},
    native_menu_data::HeardMenu,
    transactions::decision::{MenuOwner, Outcome, StaleReason},
    transactions::{BodyGuard, WindowGuard},
};
use sunrise_sim::lan::PlayerKey;

/// One guest's menu owners: the inventory menu, the crafting table and the furnace or brewing
/// stand (`GuestCrafting`), and the workstation. Each owner counts every access, so an action can
/// tell that its menu was touched.
#[derive(Default)]
pub struct GuestMenus {
    /// The inventory menu, the crafting table and the machine menu.
    pub crafting: GuestCrafting,
    /// The workstation menu the guest has open (game/network/lan_stations.rs).
    pub station: MenuOwner<Option<GuestStation>>,
    /// The transient menu engine, kept between clicks for drag state.
    pub(in crate::game) owned_menu: Option<(u64, Box<sunrise_sim::menu::Menu>)>,
    /// The trading window is live even while the guest's player state is on loan.
    pub merchant: MenuOwner<Option<GuestMerchant>>,
    /// Names the hub's container clicks of this guest, which have no menu value of their own: a
    /// click while another of the guest's is being decided is refused as busy.
    pub(in crate::game) hub: MenuOwner<()>,
    /// The successful open already announced to mods, retained through a loan of `PlayerRecord`.
    pub(in crate::game) menu_heard: Option<HeardMenu>,
    /// Installed from the start of `removed` until the general Close returns.
    pub(in crate::game) closing: bool,
    /// The storage a mod backed its open menu's slots with (`MenuRef::back_slots`);
    /// None for every menu no mod backed.
    pub(in crate::game) slot_places:
        Option<sunrise_gameplay_common::game::native_menu_values::MenuSlotPlaces>,
}

/// A menu decision's target as values only: re-resolved after the listener and refused as stale on any mismatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) struct MenuTarget {
    player: PlayerKey,
    body: BodyGuard,
    window: WindowGuard,
}

impl MenuTarget {
    pub(in crate::game) fn conn(&self) -> u32 {
        self.window.conn
    }

    /// The target player's menu owners wherever its boxes are now.
    pub(in crate::game) fn read<'a>(
        &self,
        game: &'a crate::game::ServerGame<'_>,
        lp: &'a crate::game::server_side::ServerTurn,
    ) -> Option<&'a GuestMenus> {
        game.menu_player_by_key(lp, self.player)
            .map(|player| &player.menus)
    }

    /// The listed guest's current player, body and window.
    pub(in crate::game) fn capture(game: &crate::game::ServerGame<'_>, conn: u32) -> Option<Self> {
        let guest = game.server.lan.as_ref()?.hub.guest(conn)?;
        Some(Self {
            player: guest.player,
            body: game.record_body(guest.player)?,
            window: window_guard(guest),
        })
    }

    /// Refuses unless the exact player, body and window are still current.
    pub(in crate::game) fn validate(
        &self,
        game: &crate::game::ServerGame<'_>,
    ) -> Result<(), Outcome> {
        let conn = self.window.conn;
        let guest = game
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .filter(|guest| guest.player == self.player)
            .ok_or(Outcome::Stale(StaleReason::Target))?;
        if game.record_body(self.player) != Some(self.body) {
            return Err(Outcome::Stale(StaleReason::Target));
        }
        if window_guard(guest) != self.window {
            return Err(Outcome::Stale(StaleReason::MenuInstance));
        }
        Ok(())
    }

    /// The target's menu owners through its exact key; call only after `validate`, with no callback between.
    pub(in crate::game) fn apply<'a>(
        &self,
        game: &'a mut crate::game::ServerGame<'_>,
        lp: &'a mut crate::game::server_side::ServerTurn,
    ) -> Option<&'a mut GuestMenus> {
        game.menu_player_by_key_mut(lp, self.player)
            .map(|player| &mut player.menus)
    }
}

struct QueuedMenuOpen {
    identity: i32,
    open: Option<Box<PendingMenuOpen>>,
}

/// Per-connection FIFO from root commit through publication. A root reserves the positions
/// of its opens before any callbacks reenter. The wire counter belongs to installation alone.
#[derive(Default)]
pub(in crate::game) struct MenuPublications {
    queue: VecDeque<QueuedMenuOpen>,
    holds: Arc<AtomicUsize>,
    publishing: bool,
}

impl MenuPublications {
    fn held(&self) -> bool {
        self.holds.load(Ordering::Relaxed) != 0
    }

    /// An older open, a hold or a running publication keeps a fresh open waiting.
    pub(in crate::game) fn pending(&self) -> bool {
        !self.queue.is_empty() || self.held() || self.publishing
    }
}

/// Moving or replacing the player's current menu holds publication until teardown and handoff
/// complete. Dropping the hold releases it, so an unwind never leaves the counter held.
pub(in crate::game) struct MenuOpenHold {
    conn: u32,
    holds: Option<Arc<AtomicUsize>>,
}

impl Drop for MenuOpenHold {
    fn drop(&mut self) {
        if let Some(holds) = self.holds.take() {
            holds.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

impl crate::game::ServerGame<'_> {
    /// The record behind `conn`: the acting player's from the turn, else a listed or departing one from its slot.
    fn menu_key(&self, conn: u32) -> Option<PlayerKey> {
        let players = &self.server.players;
        if players.actor_conn() == Some(conn) {
            return players.actor();
        }
        self.server
            .lan
            .as_ref()
            .and_then(|host| Players::key_of(host, conn))
            .filter(|key| players.identity(*key).is_some())
            .or_else(|| {
                players
                    .iter()
                    .find(|(key, _)| players.identity(*key).is_some_and(|id| id.conn == conn))
                    .map(|(key, _)| key)
            })
    }

    pub(in crate::game) fn menu_player_by_key<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        key: PlayerKey,
    ) -> Option<&'a ServerPlayer> {
        if self.server.players.actor() == Some(key) {
            return Some(&*lp.pl);
        }
        self.server.players.get(key).map(|record| &*record.server)
    }

    pub(in crate::game) fn menu_player_by_key_mut<'a>(
        &'a mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        key: PlayerKey,
    ) -> Option<&'a mut ServerPlayer> {
        if self.server.players.actor() == Some(key) {
            return Some(&mut *lp.pl);
        }
        self.server
            .players
            .get_mut(key)
            .map(|record| &mut *record.server)
    }

    /// `conn`'s menu owners, on its player record wherever the boxes are now.
    pub fn guest_menus<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        conn: u32,
    ) -> Option<&'a GuestMenus> {
        let key = self.menu_key(conn)?;
        self.menu_player_by_key(lp, key).map(|player| &player.menus)
    }

    pub fn guest_menus_mut<'a>(
        &'a mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) -> Option<&'a mut GuestMenus> {
        let key = self.menu_key(conn)?;
        self.menu_player_by_key_mut(lp, key)
            .map(|player| &mut player.menus)
    }

    fn menu_publications_mut<'a>(
        &'a mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) -> Option<&'a mut MenuPublications> {
        let key = self.menu_key(conn)?;
        self.menu_player_by_key_mut(lp, key)
            .map(|player| &mut player.menu_publications)
    }

    /// The addressed player's menu owns its level. Run its lifecycle there, even when
    /// a callback from another level requested it, and restore the caller's level.
    pub(in crate::game) fn in_menu_owner_level<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        run: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> R,
    ) -> Option<R> {
        let guest = self.server.lan.as_ref()?.hub.guest(conn)?;
        let dim = super::Dim::try_from_id(&guest.dimension)?;
        let level = crate::game::server_side::levels::LevelId::loaded(lp, self, dim)?;
        self.run_in_level(lp, level, run).ok()
    }

    pub(in crate::game::server_side) fn reply_predicted_menu_click(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        packet: &sunrise_protocol::packets::play::ContainerClick,
        changed: Vec<usize>,
    ) {
        if self.common.transactions.is_empty() {
            if let Some(host) = self.server.lan.as_mut() {
                host.hub.inventory_clicked(
                    conn,
                    packet,
                    &lp.common.lv.world,
                    &changed,
                    &mut ServerPlayers::new(
                        &mut self.server.players,
                        &mut lp.common.pl,
                        &mut lp.pl,
                    ),
                );
            }
        } else {
            self.reply_menu_click(lp, conn, ClickReply::Predicted(packet.clone(), changed));
        }
    }

    pub(in crate::game) fn reply_menu_click_for(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        generation: u64,
        reply: ClickReply,
    ) {
        self.after_commit(
            lp,
            sunrise_gameplay_common::game::transactions::After::MenuClick(Box::new(
                MenuClickReply {
                    conn,
                    generation,
                    reply,
                },
            )),
        );
    }

    pub(in crate::game) fn reply_menu_click(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        reply: ClickReply,
    ) {
        if let Some(guest) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
        {
            self.reply_menu_click_for(lp, conn, guest.menu_generation, reply);
        }
    }

    /// Run `removed` only after the outermost commit. An abort keeps the current menu.
    pub(in crate::game) fn request_menu_close(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        window: i32,
        generation: u64,
    ) {
        self.reply_menu_click_for(lp, conn, generation, ClickReply::Close(window));
    }

    /// An open waits for its transaction or an older publication on the same connection.
    pub(in crate::game) fn menu_open_waits(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        conn: u32,
    ) -> bool {
        !self.common.transactions.is_empty()
            || self
                .menu_key(conn)
                .and_then(|key| self.menu_player_by_key(lp, key))
                .is_some_and(|player| player.menu_publications.pending())
    }

    pub(in crate::game) fn defer_menu_open(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        open: PendingMenuOpen,
    ) -> i32 {
        self.server.staged_menu_open = match self.server.staged_menu_open.checked_sub(1) {
            Some(next) if next < 0 => next,
            _ => -1,
        };
        let identity = self.server.staged_menu_open;
        self.after_commit(
            lp,
            sunrise_gameplay_common::game::transactions::After::MenuOpen(
                conn,
                identity,
                Box::new(open),
            ),
        );
        identity
    }

    pub(in crate::game) fn reserve_menu_publication(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        identity: i32,
    ) {
        if let Some(stream) = self.menu_publications_mut(lp, conn) {
            stream.queue.push_back(QueuedMenuOpen {
                identity,
                open: None,
            });
        }
    }

    pub(in crate::game) fn publish_menu_open(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        identity: i32,
        open: Box<PendingMenuOpen>,
    ) {
        let Some(stream) = self.menu_publications_mut(lp, conn) else {
            return;
        };
        let queue = &mut stream.queue;
        if let Some(entry) = queue.iter_mut().find(|entry| entry.identity == identity) {
            entry.open = Some(open);
        } else {
            queue.push_back(QueuedMenuOpen {
                identity,
                open: Some(open),
            });
        }
        self.drain_menu_opens(lp, conn);
    }

    pub(in crate::game) fn hold_menu_opens(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) -> MenuOpenHold {
        let holds = self.menu_publications_mut(lp, conn).map(|stream| {
            stream.holds.fetch_add(1, Ordering::Relaxed);
            Arc::clone(&stream.holds)
        });
        MenuOpenHold { conn, holds }
    }

    /// Installation is complete. Keep a hold through notifications only if there are
    /// older opens to publish afterwards. An empty hold must not defer a fresh open
    /// from a block's `startOpen` event while its installed menu is still current.
    pub(in crate::game) fn release_empty_menu_open_hold(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        hold: MenuOpenHold,
    ) -> Option<MenuOpenHold> {
        if self
            .menu_publications_mut(lp, hold.conn)
            .is_some_and(|stream| !stream.queue.is_empty())
        {
            return Some(hold);
        }
        self.resume_menu_opens(lp, hold);
        None
    }

    /// The player is leaving: the opens held back never publish.
    pub(in crate::game) fn discard_menu_opens(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        hold: MenuOpenHold,
    ) {
        let conn = hold.conn;
        if let Some(stream) = self.menu_publications_mut(lp, conn) {
            stream.queue.clear();
        }
        drop(hold);
        self.drain_menu_opens(lp, conn);
    }

    pub(in crate::game) fn resume_menu_opens(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        hold: MenuOpenHold,
    ) {
        let conn = hold.conn;
        drop(hold);
        self.drain_menu_opens(lp, conn);
    }

    pub(in crate::game) fn drain_menu_opens(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        let Some(stream) = self.menu_publications_mut(lp, conn) else {
            return;
        };
        if stream.held() || stream.publishing {
            return;
        }
        stream.publishing = true;
        loop {
            let Some(stream) = self.menu_publications_mut(lp, conn) else {
                return;
            };
            if stream.held() {
                break;
            }
            let Some(open) = stream.queue.front().and_then(|entry| entry.open.as_deref()) else {
                break;
            };
            let ender = matches!(open, PendingMenuOpen::Ender(..));
            // Ender slots are in Game during the owner's turn: wait so no open overtakes this one.
            if ender && self.server.players.conn_in_action(conn) {
                break;
            }
            let Some(open) = self
                .menu_publications_mut(lp, conn)
                .and_then(|stream| stream.queue.pop_front())
                .and_then(|entry| entry.open)
            else {
                return;
            };
            self.install_pending_menu_open(lp, conn, *open);
        }
        if let Some(stream) = self.menu_publications_mut(lp, conn) {
            stream.publishing = false;
        }
    }

    pub(in crate::game) fn publish_menu_click(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        reply: MenuClickReply,
    ) {
        use sunrise_protocol::packets::play::{Clientbound as C, SetPlayerInventory};
        let MenuClickReply {
            conn,
            generation,
            reply,
        } = reply;
        if let ClickReply::Close(window) | ClickReply::ClientClose(window) = reply {
            self.close_guest_window(
                lp,
                conn,
                window,
                generation,
                matches!(reply, ClickReply::Close(_)),
            );
            return;
        }
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        let Some(i) = host.hub.guests.connection_index(conn) else {
            return;
        };
        let guest = &host.hub.guests[i];
        if guest.menu_generation != generation || guest.disconnect_pending {
            return;
        }
        let key = guest.player;
        match reply {
            ClickReply::Predicted(packet, changed) => {
                let window = host.hub.guests[i].menu.as_ref().map_or(0, |m| m.window);
                if packet.container == window {
                    host.hub.inventory_clicked(
                        conn,
                        &packet,
                        &lp.common.lv.world,
                        &changed,
                        &mut ServerPlayers::new(
                            &mut self.server.players,
                            &mut lp.common.pl,
                            &mut lp.pl,
                        ),
                    );
                }
            }
            ClickReply::Resend(window) => {
                self.with_lan_records(lp, |host, players, _, world| {
                    host.hub.resend_menu(conn, window, world, players);
                    Some(())
                });
            }
            ClickReply::Inventory => host.hub.send_inventory(
                i,
                &mut ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl),
            ),
            ClickReply::Offhand => {
                let offhand =
                    ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl)
                        .view(key)
                        .expect("a listed guest has a record")
                        .items
                        .offhand
                        .clone();
                let item = host.hub.stack(&offhand);
                host.hub.guests.update(i, |g| {
                    g.send(&C::SetPlayerInventory(SetPlayerInventory {
                        slot: 40,
                        item,
                    }));
                    g.menu_sent[45] = offhand;
                });
            }
            ClickReply::Close(_) | ClickReply::ClientClose(_) => unreachable!(),
        }
    }
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
