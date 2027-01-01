use super::*;
use sunrise_gameplay_common::game::entity::Entity as _;
use sunrise_gameplay_common::game::game_mode_common::GameModeCommonGameExt1 as _;
use sunrise_sim::lan::GuestRead;
use sunrise_sim::lan::guest::{Guest, LiveGuestView};

impl crate::game::ServerGame<'_> {
    /// Menu metadata stays on the guest while the game borrows their body and hands.
    pub(in crate::game) fn live_guest_view<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        g: &'a Guest,
    ) -> LiveGuestView<'a> {
        if self.server.players.actor_conn() != Some(g.conn) {
            let read = GuestRead::of(g, &self.server.players)
                .expect("a guest that is not acting has its record in its slot");
            return LiveGuestView::from_guest(read);
        }
        let motion = lp.common.pl.player.as_ref();
        let body = crate::game::server_side::players::turn_body_view(&lp.common.pl, &lp.pl);
        let (position, eye_height) = motion.map_or_else(
            || {
                let mode = crate::game::server_side::players::turn_mode_view(&lp.common.pl, &lp.pl);
                (body.body.position(), g.eye_height(body, mode))
            },
            |p| {
                (
                    [p.position.x, p.position.y, p.position.z],
                    f64::from(p.dimensions.eye_height),
                )
            },
        );
        LiveGuestView {
            uuid: g.uuid,
            position,
            eye_height,
            creative: self.instabuild(lp),
            spectator: self.common.spectator(&lp.common),
            motion,
            inventory: &lp.common.pl.inventory,
            selected: lp.common.pl.selected,
            offhand: lp.common.pl.offhand.as_ref(),
        }
    }

    /// `ContainerEntity.isChestVehicleStillValid`: the chest minecart or chest
    /// boat is still there and within the guest's entity interaction range
    /// plus 4 of its box.
    pub(in crate::game::server_side) fn chest_vehicle_still_valid(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: i32,
        g: &Guest,
    ) -> bool {
        let level = &lp.common.lv;
        let bounds = level
            .bodies
            .carts
            .iter()
            .find_map(|(key, c)| {
                let base = level
                    .store
                    .base(key)
                    .filter(|base| base.id.get() as i32 == id)?;
                Some(c.bounds(base))
            })
            .or_else(|| {
                level.bodies.boats.iter().find_map(|(key, b)| {
                    let base = level
                        .store
                        .base(key)
                        .filter(|base| base.id.get() as i32 == id)?;
                    Some(b.bounds(base))
                })
            });
        bounds.is_some_and(|b| guest_within_entity_range(&self.live_guest_view(lp, g), &b, 4.0))
    }
    /// `stillValid` of the guest's open container: its blocks are still there
    /// and in reach, or its vehicle exists and is in reach. True with none open.
    pub(in crate::game) fn container_menu_valid(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        g: &Guest,
    ) -> bool {
        let Some(host) = self.server.lan.as_ref() else {
            return true;
        };
        g.menu.as_ref().is_none_or(|m| {
            m.still_valid_for(
                &host.hub.loop_context,
                &lp.common.lv.world,
                &self.live_guest_view(lp, g),
            ) && !matches!(m.slots, Slots::Block((_, y, id))
                    if y == sunrise_gameplay_common::game::minecarts::CART_KEY_Y
                        && !self.chest_vehicle_still_valid(lp, id, g))
        })
    }
    /// `Player.remove(CHANGED_DIMENSION)` removes both menus without dropping
    /// a cursor that still fits. Overflow belongs in the level the guest left.
    /// Return the retired nonzero window in case the trip fails before sending a respawn.
    pub(in crate::game::server_side) fn guest_close_menus_for_travel(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) -> (Option<i32>, super::super::lan_menus::MenuOpenHold) {
        let hold = self.hold_menu_opens(lp, conn);
        let retired = self.guest_remove_menus(lp, conn, MenuRemoval::ChangedDimension, false);
        (retired, hold)
    }
    /// `ContainerOpenersCounter.incrementOpeners` / `ContainerOpenersCounter.decrementOpeners`:
    /// the first opener and the last closer each trigger a sound and game event.
    pub(in crate::game) fn guest_container_opener(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        pos: (i32, i32, i32),
        partner: Option<(i32, i32, i32)>,
        open: bool,
    ) {
        let acting = self.server.players.actor_conn() == Some(conn);
        let spectator = if acting {
            self.common.spectator(&lp.common)
        } else {
            let Some(guest) = self
                .server
                .lan
                .as_ref()
                .and_then(|host| host.hub.guest(conn))
            else {
                return;
            };
            sunrise_sim::lan::PlayerRecords::mode_view(&self.server.players, guest.player)
                .expect("a guest that is not acting has its record in its slot")
                .spectator()
        };
        if spectator || !self.container_openers_changed_for(lp, pos, partner, open) {
            return;
        }
        let state = lp.common.lv.world.block(pos.0, pos.1, pos.2);
        let name = &self.common.res.facts().get(state).name;
        let shulker = sunrise_gameplay_common::chests::is_shulker_box(name);
        // Resolve the sound before the game event; its listener can replace the block.
        let sound = self.resolve_container_sound(lp, pos, name, open);
        // ContainerOpenersCounter calls onOpen/onClose before the game event;
        // ShulkerBoxBlockEntity emits its game event before playing its sound.
        if !shulker && let Some((sound, at)) = sound {
            self.play_container_sound(lp, sound, at);
        }
        let event = if open {
            "minecraft:container_open"
        } else {
            "minecraft:container_close"
        };
        let post = |game: &mut Self, lp: &mut crate::game::server_side::ServerTurn| {
            game.post_block_game_event(
                lp,
                event,
                [pos.0, pos.1, pos.2],
                Some(sunrise_sim::mobs::Who::Player),
                None,
            );
        };
        if acting {
            post(self, lp);
        } else {
            self.as_player(lp, conn, post);
        }
        if shulker && let Some((sound, at)) = sound {
            self.play_container_sound(lp, sound, at);
        }
    }
    pub fn guest_disconnected(&mut self, lp: &mut crate::game::server_side::ServerTurn, conn: u32) {
        let hold = self.hold_menu_opens(lp, conn);
        self.guest_remove_menus(lp, conn, MenuRemoval::Disconnected, false);
        self.resume_menu_opens(lp, hold);
    }
    /// Whether the mods let the guest open the menu `kind` (`native_container_opened`),
    /// heard with the guest's state swapped in. Asked before the menu that
    /// was open closes. None if the guest's turn cannot be entered.
    pub(in crate::game) fn guest_may_open(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        kind: &str,
        pos: Option<[i32; 3]>,
    ) -> Option<bool> {
        let guest = self.server.lan.as_ref()?.hub.guest(conn)?;
        if !guest.participates_in_player_simulation() || guest.disconnect_pending {
            return None;
        }
        let (uuid, name) = (guest.uuid, guest.name.clone());
        let hook = |game: &mut Self, lp: &mut crate::game::server_side::ServerTurn| {
            let mut cancel = false;
            game.native_container_opened(lp, uuid, &name, kind, pos, &mut cancel);
            !cancel
        };
        // The guest whose turn it is is in place already.
        if self.server.players.actor_conn() == Some(conn) {
            Some(hook(self, lp))
        } else {
            self.as_player(lp, conn, hook)
        }
    }
    /// `AbstractContainerMenu.stillValid` of whatever menu the guest has open
    /// (a container or vehicle, a trade, the crafting table, a station, a
    /// lectern, a mount's inventory). True when none is open.
    pub(in crate::game::server_side) fn guest_menu_still_valid(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        conn: u32,
    ) -> bool {
        let Some(host) = self.server.lan.as_ref() else {
            return true;
        };
        let Some(g) = host.hub.guest(conn) else {
            return true;
        };
        if !self.container_menu_valid(lp, g) {
            return false;
        }
        let p = self.server.players.by_conn(host, conn);
        let menus = self.guest_menus(lp, conn);
        menus
            .and_then(|m| m.crafting.table.as_ref())
            .is_none_or(|t| self.lan_table_valid(lp, g, t.3))
            && menus
                .and_then(|m| m.station.as_ref())
                .is_none_or(|s| self.lan_station_valid(lp, g, s))
            && p.and_then(|p| p.server.lectern.as_ref())
                .is_none_or(|l| self.lan_lectern_valid(lp, g, l.key))
            && menus
                .and_then(|m| m.merchant.as_ref())
                .and_then(|m| m.merchant.mob)
                .is_none_or(|id| self.lan_merchant_valid(lp, g, id))
            && p.and_then(|p| p.server.mount_window.as_ref())
                .is_none_or(|m| self.lan_mount_valid(lp, g, m.mob))
    }
    /// The check before a menu click: a menu that is no longer valid closes
    /// (returning what it held, as `ContainerClose` does) and the client's
    /// window with it, so the click lands on nothing
    /// (`ServerGamePacketListenerImpl.handleContainerClick` and the others
    /// ask `stillValid` first).
    pub(in crate::game::server_side) fn guest_validate_menu(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) -> bool {
        if self.guest_menu_still_valid(lp, conn) {
            return true;
        }
        self.guest_close_menus_and_tell(lp, conn);
        false
    }
    /// `ServerPlayer.tick`'s `stillValid`: a guest's block container closes
    /// once its block is removed or out of reach. Death removes every kind
    /// of open menu through the same cleanup and synchronous close boundary.
    pub(in crate::game) fn lan_container_tick_one(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        let Some(dead) = self.server.lan.as_ref().and_then(|host| {
            let level = lp.lv.hub_level();
            let g = host.hub.guest(conn).filter(|g| host.hub.here(level, g))?;
            let dead = self.command_guest_read(lp, conn)?.body.death.dead;
            let close = (dead
                && super::super::native_menus::open_menu_of(
                    host,
                    &self.server.players,
                    &lp.pl,
                    conn,
                )
                .is_some())
                || !self.container_menu_valid(lp, g);
            close.then_some(dead)
        }) else {
            return;
        };
        self.guest_close_menus(
            lp,
            conn,
            if dead {
                MenuRemoval::Killed
            } else {
                MenuRemoval::Live
            },
        );
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn lan_containers_tick(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let level = lp.lv.hub_level();
        let conns: Vec<u32> = host
            .hub
            .guests
            .iter()
            .filter(|g| host.hub.here(level, g) && !self.player_tick_canceled(g.conn))
            .map(|g| g.conn)
            .collect();
        for conn in conns {
            self.lan_container_tick_one(lp, conn);
        }
    }
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
