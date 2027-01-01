//! Workstation menus for LAN guests: the screen a guest's use opens runs on
//! the host's menu engine (`sunrise_client::menu`), the one single player
//! uses, with vanilla's packets: OpenScreen with the station's `MenuType`,
//! container clicks, `ServerboundContainerButtonClickPacket`, the content and
//! data slot sync after each (`broadcastChanges`), and the inputs back into
//! the inventory when the menu closes (`AbstractContainerMenu.clearContainer`).
use super::lan_crafting::{NO_RECORD, conn_player, conn_player_mut, mode_record_view, record_view};
use crate::game::ServerGame;
use crate::game::server_side::players::{ServerPlayers, ServerPlayersRef};
use mod_api::item::menu::AnvilCraftInputs;
use sunrise_core::random::RandomSource;
use sunrise_gameplay_common::game::{
    api_values::TryIntoApi,
    lan_menu_data::GuestStation,
    lan_station_data::menu_of,
    stations_common::{Kind as StationKind, Station},
    transactions::After,
};
use sunrise_items::items::ItemStack;
use sunrise_level::containers::BlockEntity;
use sunrise_protocol::packets::play::{self, Clientbound as C};
use sunrise_sim::lan::{PlayerProgress as _, PlayerRecords as _};
use sunrise_sim::menu::{GrindstoneTakeEdits, Kind, Menu, QuickCraftDrag};

/// A guest's open lectern: `LecternMenu` over the block entity, made on the
/// menu engine for each click (`Game::lectern_menu`).
pub(in crate::game) struct GuestLectern {
    pub(in crate::game) window: i32,
    pub(in crate::game) state: i32,
    pub(in crate::game) key: (i32, i32, i32),
    /// Persistent quick-craft (drag) state across rebuilt lectern menus.
    pub(in crate::game) drag: QuickCraftDrag,
    /// The book and page the client was last sent (`broadcastChanges`).
    pub(in crate::game) sent: Option<(Option<ItemStack>, i32)>,
}

impl ServerGame<'_> {
    /// A workstation a guest's use opened (`ServerPlayer.openMenu`); false
    /// when guests can't use that one yet.
    pub fn lan_open_station(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        station: &Station,
    ) -> bool {
        let Some((menu_type, kind, _)) = menu_of(station.kind) else {
            return false;
        };
        // The hub may already have the new button map while native advancement
        // hooks are still ahead of UpdateRecipes. Do not open on an unpublished map.
        if kind == Kind::Stonecutter
            && self
                .server
                .lan
                .as_ref()
                .is_some_and(|host| host.hub.native_reload_pending)
        {
            return true;
        }
        // The mods may stop the menu; the click is spent.
        if self.guest_may_open(lp, conn, menu_type, Some(station.pos)) != Some(true) {
            return true;
        }
        self.guest_replace_menu(lp, conn, false, |game, lp| {
            let title = sunrise_protocol::text::translatable(station.kind.title_key(), &[]);
            let Some(host) = game.server.lan.as_mut() else {
                return true;
            };
            let Some(window) = host.hub.open_window(
                conn,
                menu_type,
                title,
                &mut ServerPlayers::new(&mut game.server.players, &mut lp.common.pl, &mut lp.pl),
            ) else {
                return true;
            };
            let mut menu = Box::new(Menu::new(kind));
            menu.set_registry_id(Some(menu_type));
            if kind == Kind::Stonecutter {
                menu.stone.server_buttons = game
                    .server
                    .lan
                    .as_ref()
                    .map(|host| host.hub.sync_data().stonecutter_buttons.clone());
            }
            let hooked = !mod_api::__private::mods().is_empty();
            menu.anvil_hook = kind == Kind::Anvil;
            menu.grind_hook = kind == Kind::Grindstone;
            menu.item_smithed_hook = kind == Kind::Smithing && hooked;
            if kind == Kind::Enchanting {
                // EnchantmentMenu copies Player.getEnchantmentSeed(), made when the player's
                // data loaded (or 0 for a new player), never drawn here (#6705).
                let seed = game.server.lan.as_ref().and_then(|host| {
                    let key = host.hub.guest(conn)?.player;
                    let players =
                        ServerPlayersRef::new(&game.server.players, &lp.common.pl, &lp.pl);
                    players.progress_view(key).map(|p| p.data.xp_seed)
                });
                if let Some(seed) = seed {
                    menu.data[3] = seed;
                }
            }
            if kind == Kind::Beacon {
                menu.data = game.beacon_data(lp, station.pos).to_vec();
            }
            if let Some(menus) = game.guest_menus_mut(lp, conn) {
                *menus.station = Some(GuestStation {
                    window,
                    state: 0,
                    kind: station.kind,
                    pos: station.pos,
                    menu,
                    sent_data: Vec::new(),
                    last_sound: 0,
                });
            }
            game.lan_send_station(lp, conn);
            game.player_menu_opening(lp, conn);
            true
        })
    }

    /// Runs `op` on the guest's open station (window `window`, any when
    /// None) with their inventory in it, then sends what changed. False when
    /// no such window is open.
    pub fn lan_station_op(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        window: Option<i32>,
        op: impl FnOnce(&mut Menu, &sunrise_sim::menu::Env),
    ) -> bool {
        self.lan_station_op_clicked(lp, conn, window, None, op)
    }

    /// Deliver any pending `AnvilMenu.createResult` or `GrindstoneMenu.createResult` hook
    /// live after a slot write or rename, updating `menu`'s result in place.
    pub(in crate::game::server_side) fn lan_station_deliver_result(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gi: usize,
        kind: StationKind,
        pos: [i32; 3],
        menu: &mut Menu,
    ) {
        let (uuid, entity_id) = self
            .server
            .lan
            .as_ref()
            .map(|host| (host.hub.guests[gi].uuid, host.hub.guests[gi].entity_id))
            .unwrap_or((0, 0));
        if kind == StationKind::Anvil
            && menu.anvil_created()
            && mod_api::__private::listened(mod_api::HookId::AnvilUpdate)
            && let Some((inputs, mut result)) = menu.anvil_update()
        {
            self.api_anvil_update(lp, uuid, entity_id, pos, inputs, &mut result);
            menu.anvil_updated(result);
        }
        if kind == StationKind::Grindstone && menu.grindstone_created() && menu.grind_hook {
            if mod_api::__private::listened(mod_api::HookId::GrindstonePlace) {
                let mut cancel = false;
                let edits = self.api_grindstone_place(
                    lp,
                    uuid,
                    entity_id,
                    pos,
                    menu.grindstone_place(),
                    &mut cancel,
                );
                menu.grindstone_placed(edits, cancel);
            } else {
                menu.grindstone_placed(Default::default(), false);
            }
        }
    }

    /// `lan_station_op` for `op` that makes `click`, which the mods decide first when it is a
    /// pickup they listen to (`guest_menu_op_decided`).
    pub(in crate::game::server_side) fn lan_station_op_clicked(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        window: Option<i32>,
        click: Option<super::lan_pickup::Click>,
        op: impl FnOnce(&mut Menu, &sunrise_sim::menu::Env),
    ) -> bool {
        let Some((owner, mut gs)) = self.guest_menus_mut(lp, conn).and_then(|p| {
            let owner = p.station.id();
            Some((
                owner,
                // Lifted, not taken: mods deciding the click still see the station open.
                p.station
                    .lift_if(|s| window.is_none_or(|w| s.window == w))?,
            ))
        }) else {
            return false;
        };
        let guest = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().position(|g| g.conn == conn))
            .filter(|&gi| {
                !self.server.lan.as_ref().is_some_and(|h| {
                    mode_record_view(&self.server.players, lp, h.hub.guests[gi].player).spectator()
                })
            });
        if let Some(gi) = guest {
            let smithing_before = (gs.kind == StationKind::Smithing).then(|| {
                (0..=3)
                    .map(|s| gs.menu.slot(s).cloned())
                    .collect::<Vec<_>>()
            });
            let track_results = matches!(gs.kind, StationKind::Anvil | StationKind::Grindstone);
            let pos = gs.pos;
            let kind = gs.kind;
            if gs.kind == StationKind::Grindstone && !self.common.transactions.is_empty() {
                self.journal_guest_click(lp, conn);
                self.journal_station_click(conn, owner, &gs);
            }
            let _ = gs.menu.anvil_created();
            let _ = gs.menu.grindstone_created();
            if let Some(click) = click.filter(|_| track_results) {
                self.guest_menu_action(
                    lp,
                    gi,
                    &mut gs.menu,
                    Some(click),
                    None,
                    |game, lp, menu, stacked| {
                        let mut rest =
                            game.guest_menu_op_with(lp, gi, menu, stacked, |menu, env| {
                                menu.track_results(true);
                                menu.start_click(env, click.0, click.1, click.2)
                            })?;
                        loop {
                            game.lan_station_deliver_result(lp, gi, kind, pos, menu);
                            game.lan_station_finish_take(lp, conn, gi, pos, menu);
                            let Some(step) = rest.ok().flatten() else {
                                break;
                            };
                            let next =
                                game.guest_menu_op_with(lp, gi, menu, None, |menu, env| {
                                    menu.resume_click(env, step)
                                })?;
                            rest = Ok(next);
                        }
                        menu.track_results(false);
                        Some(())
                    },
                );
            } else {
                self.guest_menu_op_decided(lp, gi, &mut gs.menu, click, None, |menu, env| {
                    op(menu, env);
                });
                if track_results {
                    self.lan_station_deliver_result(lp, gi, kind, pos, &mut gs.menu);
                    self.lan_station_finish_take(lp, conn, gi, pos, &mut gs.menu);
                }
            }
            if gs.kind == StationKind::Smithing
                && smithing_before.is_some_and(|slots| {
                    slots
                        .iter()
                        .enumerate()
                        .any(|(s, b)| gs.menu.slot(s) != b.as_ref())
                })
            {
                let (uuid, name) = self
                    .server
                    .lan
                    .as_ref()
                    .map(|host| {
                        let guest = &host.hub.guests[gi];
                        (guest.uuid, guest.name.clone())
                    })
                    .unwrap_or((0, String::new()));
                let mut result = gs.menu.slot(3).cloned();
                self.native_prepare_smithing(lp, uuid, &name, gs.pos, &mut result);
                let __at = sunrise_gameplay_common::game::SideGame::at_ref(self, lp);
                let env = self.menu_env(lp, &__at);
                gs.menu.set_slot(&env, 3, result);
            }
            self.lan_station_sounds(&mut gs);
            if let Some(amount) = gs.menu.ground.take() {
                self.grindstone_taken(lp, gs.pos, amount);
            }
            // ItemSmithedEvent comes before the rest of SmithingMenu.onTake.
            let smithed = std::mem::take(&mut gs.menu.item_smithed);
            if let Some((uuid, entity_id)) = self
                .server
                .lan
                .as_ref()
                .map(|host| (host.hub.guests[gi].uuid, host.hub.guests[gi].entity_id))
            {
                for (inputs, result) in &smithed {
                    self.native_player_item_smithed(lp, uuid, entity_id, inputs, result);
                }
            }
            if gs.kind == StationKind::Smithing && std::mem::take(&mut gs.menu.combined) {
                self.server_level_event_at(lp, 1044, pos, 0);
            }
            if let Some(button) = gs.menu.enchant_button.take() {
                self.lan_enchant(lp, gi, &mut gs, button);
            }
            if std::mem::take(&mut gs.menu.enchant_changed) {
                self.lan_enchant_offers(lp, gi, &mut gs);
            }
        }
        let window = gs.window;
        let grindstone = gs.kind == StationKind::Grindstone;
        if let Some(menus) = self.guest_menus_mut(lp, conn)
            && menus.station.id() == owner
            && menus.station.is_none()
        {
            *menus.station = Some(gs);
        }
        if grindstone {
            self.after_commit(lp, After::StationContent(conn, owner, window));
        } else {
            self.lan_send_station(lp, conn);
        }
        true
    }

    /// `LecternBlock.openScreen` for a guest: `minecraft:lectern` over the
    /// block entity, with its book and page.
    pub(in crate::game) fn lan_open_lectern(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        key: (i32, i32, i32),
    ) {
        if self.guest_may_open(lp, conn, "minecraft:lectern", Some([key.0, key.1, key.2]))
            != Some(true)
        {
            return;
        }
        self.guest_replace_menu(lp, conn, false, |game, lp| {
            let title = sunrise_protocol::text::translatable("container.lectern", &[]);
            let Some(host) = game.server.lan.as_mut() else {
                return;
            };
            let Some(window) = host.hub.open_window(
                conn,
                "minecraft:lectern",
                title,
                &mut ServerPlayers::new(&mut game.server.players, &mut lp.common.pl, &mut lp.pl),
            ) else {
                return;
            };
            if let Some(host) = game.server.lan.as_ref()
                && let Some(play) =
                    conn_player_mut(&mut game.server.players, &mut lp.pl, host, conn)
            {
                play.lectern = Some(GuestLectern {
                    window,
                    state: 0,
                    key,
                    drag: QuickCraftDrag::default(),
                    sent: None,
                });
            }
            game.lan_send_lectern(lp, conn, true);
            game.player_menu_opening(lp, conn);
        })
    }

    /// The lectern's book and page for the client: everything (`all`), or
    /// what changed since it was last sent.
    pub(in crate::game::server_side) fn lan_send_lectern(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        all: bool,
    ) {
        let Some((key, window, sent)) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| conn_player(&self.server.players, &lp.pl, host, conn))
            .and_then(|p| p.lectern.as_ref())
            .map(|gl| (gl.key, gl.window, &gl.sent))
        else {
            return;
        };
        let (book, page) = match lp.common.lv.world.block_entities.get(&key) {
            Some(BlockEntity::Lectern(l)) => (&l.book, l.page),
            _ => (&None, 0),
        };
        if !all
            && sent
                .as_ref()
                .is_some_and(|(old, p)| old == book && *p == page)
        {
            return;
        }
        let page_changed = sent.as_ref().is_none_or(|(_, p)| *p != page);
        let book = book.clone();
        let now = Some((book.clone(), page));
        if let Some(host) = self.server.lan.as_mut()
            && let Some(gi) = host.hub.guests.connection_index(conn)
            && let Some(gl) = conn_player_mut(&mut self.server.players, &mut lp.pl, host, conn)
                .and_then(|p| p.lectern.as_mut())
        {
            gl.sent = now;
            gl.state = (gl.state + 1) & 0x7FFF;
            let state = gl.state;
            host.hub.send_menu_snapshot(
                gi,
                window,
                state,
                &[book],
                &mut ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl),
            );
            if all || page_changed {
                host.hub.send_to(
                    conn,
                    &C::ContainerSetData(play::ContainerSetData {
                        container: window,
                        id: 0,
                        value: page as i16,
                    }),
                );
            }
        }
    }

    /// Runs `op` on the guest's lectern menu (window `window`) with their
    /// inventory, the block entity takes the book and page back, and the
    /// client gets what changed. False when no such window is open.
    pub(in crate::game::server_side) fn lan_lectern_op(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        window: i32,
        op: impl FnOnce(&mut Menu, &sunrise_sim::menu::Env),
    ) -> bool {
        self.lan_lectern_op_clicked(lp, conn, window, None, op)
    }

    /// `lan_lectern_op` for `op` that makes `click` (see `lan_station_op_clicked`).
    pub(in crate::game::server_side) fn lan_lectern_op_clicked(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        window: i32,
        click: Option<super::lan_pickup::Click>,
        op: impl FnOnce(&mut Menu, &sunrise_sim::menu::Env),
    ) -> bool {
        let Some((key, drag)) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| conn_player(&self.server.players, &lp.pl, host, conn))
            .and_then(|p| p.lectern.as_ref())
            .filter(|l| l.window == window)
            .map(|l| (l.key, l.drag.clone()))
        else {
            return false;
        };
        let guest = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().position(|g| g.conn == conn))
            .filter(|&gi| {
                !self.server.lan.as_ref().is_some_and(|h| {
                    mode_record_view(&self.server.players, lp, h.hub.guests[gi].player).spectator()
                })
            });
        if let Some(gi) = guest
            && let Some(mut menu) = self.lectern_menu(lp, key)
        {
            menu.set_quick_craft_state(drag);
            // Player.mayBuild: survival and creative.
            let may_build = self.server.lan.as_ref().is_some_and(|host| {
                matches!(
                    mode_record_view(&self.server.players, lp, host.hub.guests[gi].player)
                        .game_mode(),
                    0 | 1
                )
            });
            if self
                .guest_menu_op_decided(lp, gi, &mut menu, click, None, |menu, env| {
                    menu.may_build = may_build;
                    op(menu, env);
                })
                .is_some()
            {
                self.lectern_menu_done(lp, key, &menu);
                if let Some(gl) = self
                    .server
                    .lan
                    .as_ref()
                    .and_then(|host| {
                        conn_player_mut(&mut self.server.players, &mut lp.pl, host, conn)
                    })
                    .and_then(|p| p.lectern.as_mut())
                {
                    gl.drag = menu.quick_craft_state();
                }
            }
        }
        self.lan_send_lectern(lp, conn, true);
        true
    }

    /// A click on the guest's lectern window; false for other windows.
    pub(in crate::game) fn lan_lectern_click(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        p: &play::ContainerClick,
    ) -> bool {
        let click = super::lan_pickup::click_of(p);
        self.lan_lectern_op_clicked(lp, conn, p.container, Some(click), |menu, env| {
            let _ = menu.click(env, click.0, click.1, click.2);
        })
    }

    /// Result-slot onTake runs before doClick checks for another result or drops the stack.
    pub(in crate::game::server_side) fn lan_station_finish_take(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        gi: usize,
        pos: [i32; 3],
        menu: &mut Menu,
    ) {
        if let Some(craft) = menu.anvil_craft.take() {
            let pre = mod_api::__private::listened(mod_api::HookId::AnvilCraftPre);
            let post = mod_api::__private::listened(mod_api::HookId::AnvilCraftPost);
            let snapshot = (pre || post).then(|| craft.try_into_api().ok()).flatten();
            let inputs = snapshot
                .as_ref()
                .map(|(left, right, output)| AnvilCraftInputs {
                    left: left.as_ref(),
                    right: right.as_ref(),
                    output,
                    xp_cost: craft.cost,
                });
            let player = (pre || post)
                .then(|| self.server.lan.as_ref()?.hub.guests.get(gi))
                .flatten()
                .map(|g| (g.uuid, g.name.clone()));
            if pre && let (Some((uuid, name)), Some(inputs)) = (&player, &inputs) {
                let mut cancel = false;
                self.native_anvil_craft_pre(lp, *uuid, name, pos, inputs, &mut cancel);
                if cancel {
                    return;
                }
            }
            menu.record_anvil_charge();
            let charge = std::mem::take(&mut menu.level_change);
            if charge != 0 {
                let _ = self.as_player_at(lp, gi, conn, |g, lp| g.give_levels(lp, charge));
            }
            menu.anvil_take_material(&self.menu_env(
                lp,
                &sunrise_gameplay_common::game::SideGame::at_ref(self, lp),
            ));
            self.lan_station_deliver_result(lp, gi, StationKind::Anvil, pos, menu);
            menu.anvil_take_input(&self.menu_env(
                lp,
                &sunrise_gameplay_common::game::SideGame::at_ref(self, lp),
            ));
            self.lan_station_deliver_result(lp, gi, StationKind::Anvil, pos, menu);
            menu.combined = false;
            self.anvil_used(lp, pos, menu.creative);
            if post && let (Some((uuid, name)), Some(inputs)) = (player, inputs) {
                self.native_anvil_craft_post(lp, uuid, &name, pos, &inputs);
            }
        }
        if let Some(take) = menu.grind_take.take() {
            let edits = if mod_api::__private::listened(mod_api::HookId::GrindstoneTake)
                && let Some(guest) = self
                    .server
                    .lan
                    .as_ref()
                    .and_then(|host| host.hub.guests.get(gi))
            {
                let (uuid, entity_id) = (guest.uuid, guest.entity_id);
                let mut cancel = false;
                let edits = self.api_grindstone_take(lp, uuid, entity_id, pos, &take, &mut cancel);
                if cancel {
                    return;
                }
                edits
            } else {
                let xp = if take.xp >= 0 {
                    take.xp
                } else {
                    let amount = take.vanilla_amount(&self.menu_env(
                        lp,
                        &sunrise_gameplay_common::game::SideGame::at_ref(self, lp),
                    ));
                    self.journal_level_random(lp);
                    sunrise_sim::stations::grindstone_xp_roll(
                        amount,
                        lp.common.lv.world.random.get_mut(),
                    ) as i32
                };
                GrindstoneTakeEdits::initial(xp)
            };
            self.grindstone_award(lp, pos, edits.xp.max(0) as u32);
            menu.set_slot(
                &self.menu_env(
                    lp,
                    &sunrise_gameplay_common::game::SideGame::at_ref(self, lp),
                ),
                0,
                edits.new_top,
            );
            self.lan_station_deliver_result(lp, gi, StationKind::Grindstone, pos, menu);
            menu.set_slot(
                &self.menu_env(
                    lp,
                    &sunrise_gameplay_common::game::SideGame::at_ref(self, lp),
                ),
                1,
                edits.new_bottom,
            );
            self.lan_station_deliver_result(lp, gi, StationKind::Grindstone, pos, menu);
            menu.grindstone_inputs_changed(&self.menu_env(
                lp,
                &sunrise_gameplay_common::game::SideGame::at_ref(self, lp),
            ));
            self.lan_station_deliver_result(lp, gi, StationKind::Grindstone, pos, menu);
        }
    }

    /// `EnchantmentMenu.slotsChanged` with a level: the costs and clues for
    /// the guest's seed and the bookshelves around the table.
    pub(in crate::game::server_side) fn lan_enchant_offers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gi: usize,
        gs: &mut GuestStation,
    ) {
        let (seed, guest_uuid, guest_entity_id, guest_name) = self
            .server
            .lan
            .as_ref()
            .map(|host| {
                let guest = &host.hub.guests[gi];
                let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
                (
                    players
                        .progress_view(guest.player)
                        .expect(NO_RECORD)
                        .data
                        .xp_seed,
                    guest.uuid,
                    guest.entity_id,
                    guest.name.clone(),
                )
            })
            .unwrap_or((0, 0, 0, String::new()));
        let bookcases = self.count_bookshelves(lp, gs.pos);
        let offers = if mod_api::__private::mods().is_empty() {
            sunrise_sim::stations::enchant_offers(
                &self.stations().enchantments,
                self.items(),
                seed,
                bookcases,
                gs.menu.slot(0),
            )
        } else {
            // EnchantmentLevelSetEvent for each row after slotsChanged cleared a
            // cost below its row; the offers are then made with the levels the
            // mods left.
            let mut drawn = [None; 3];
            sunrise_sim::stations::enchant_offers_leveled(
                &self.stations().enchantments,
                self.items(),
                seed,
                bookcases,
                gs.menu.slot(0),
                |row, cost| *drawn[row].insert(cost),
            );
            let mut levels = drawn.map(|cost| cost.unwrap_or(0));
            if let Some(item) = gs
                .menu
                .slot(0)
                .and_then(|item| TryIntoApi::try_into_api(item).ok())
            {
                for (row, original) in drawn.iter().enumerate() {
                    if let Some(original_level) = *original {
                        let offer = mod_api::item::stations::EnchantmentRow {
                            player: guest_uuid,
                            player_entity_id: guest_entity_id,
                            row: row as i32,
                            power: bookcases,
                            item: &item,
                            original_level,
                        };
                        self.native_enchantment_level_set(lp, gs.pos, &offer, &mut levels[row]);
                    }
                }
            }
            sunrise_sim::stations::enchant_offers_leveled(
                &self.stations().enchantments,
                self.items(),
                seed,
                bookcases,
                gs.menu.slot(0),
                |row, _| levels[row],
            )
        };
        let mut costs = offers.costs;
        self.native_prepare_item_enchant(lp, guest_uuid, &guest_name, gs.pos, &mut costs);
        let mut clues = offers.clues;
        for i in 0..3 {
            // A cost a mod changed shows the clue of the list it will give.
            if costs[i] != offers.costs[i]
                && let Some(stack) = gs.menu.slot(0)
            {
                clues[i] = sunrise_sim::stations::enchant_clue(
                    &self.stations().enchantments,
                    self.items(),
                    seed,
                    i,
                    costs[i],
                    stack,
                );
            }
        }
        for i in 0..3 {
            gs.menu.data[i] = costs[i];
            let clue = clues[i].as_ref();
            gs.menu.data[4 + i] = clue
                .and_then(|(e, _)| {
                    self.server
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.registry_id("minecraft:enchantment", e))
                })
                .unwrap_or(-1);
            gs.menu.data[7 + i] = clue.map_or(-1, |(_, l)| *l as i32);
        }
        gs.menu.data[3] = seed;
    }

    /// `EnchantmentMenu.clickMenuButton`'s `access.execute`: the item gets
    /// the offer's enchantments, the guest pays its levels and lapis and
    /// gets a new seed, the table sounds, and the offers are made again.
    pub(in crate::game::server_side) fn lan_enchant(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gi: usize,
        gs: &mut GuestStation,
        button: usize,
    ) {
        let Some(item) = gs.menu.slot(0).cloned() else {
            return;
        };
        let Some((seed, creative, conn, uuid, entity_id, name)) =
            self.server.lan.as_ref().map(|host| {
                let g = &host.hub.guests[gi];
                let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
                (
                    players
                        .progress_view(g.player)
                        .expect(NO_RECORD)
                        .data
                        .xp_seed,
                    players.mode_view(g.player).expect(NO_RECORD).creative(),
                    g.conn,
                    g.uuid,
                    g.entity_id,
                    g.name.clone(),
                )
            })
        else {
            return;
        };
        let Some(enchanted) = self.table_enchant(lp, seed, button, gs.menu.data[button], &item)
        else {
            return;
        };
        let enchanted_for_hook = enchanted.clone();
        let need = button as i32 + 1;
        // The enchantments the item got, for PlayerEnchantItemEvent.
        let given = mod_api::__private::listened(mod_api::HookId::PlayerEnchantItem).then(|| {
            sunrise_sim::stations::enchantment_list(
                &self.stations().enchantments,
                self.items(),
                seed,
                button,
                gs.menu.data[button],
                &item,
            )
        });
        // Player.onEnchantmentPerformed, and EnchantmentMenu's awardStat(ENCHANT_ITEM).
        let entered = self.as_player(lp, conn, |game, lp| {
            game.enchantment_performed(lp, need);
            // Player.onEnchantmentPerformed draws the next seed from the player's own random
            // right after charging the levels, before the enchant reaches any listener.
            if let Some(seed) = lp.common.pl.player.as_mut().map(|m| m.random.next_int()) {
                lp.pl.data.xp_seed = seed;
            }
            game.award_custom_stat(lp, "enchant_item", 1);
            if let Some(given) = &given {
                game.native_player_enchant_item(lp, uuid, entity_id, &enchanted, given);
            }
            // CriteriaTriggers.ENCHANTED_ITEM, with the levels it cost.
            game.trigger_enchanted_item(lp, &enchanted, need);
        });
        // The enchant commits as a whole or not at all: a refused turn (the guest missing,
        // already in a turn, or its body not initialised) leaves the item, the lapis, the seed
        // and the offers as they were (#6716).
        if entered.is_none() {
            return;
        }
        let __at = sunrise_gameplay_common::game::SideGame::at_ref(self, lp);
        let env = self.menu_env(lp, &__at);
        let lapis = gs.menu.slot(1).cloned().filter(|_| !creative).map(|mut l| {
            l.count = l.count.saturating_sub(need as u32);
            l
        });
        gs.menu.set_slot(&env, 0, Some(enchanted));
        if !creative {
            gs.menu.set_slot(&env, 1, lapis.filter(|l| l.count > 0));
        }
        gs.menu.enchant_changed = false;
        self.lan_enchant_offers(lp, gi, gs);
        let pitch = lp.common.lv.world.random.get_mut().next_float() * 0.1 + 0.9;
        let at = gs.pos.map(|v| f64::from(v) + 0.5);
        self.server_play_sound("minecraft:block.enchantment_table.use", at, 1.0, pitch);
        self.native_enchant_item(lp, uuid, &name, gs.pos, &enchanted_for_hook, need);
    }

    /// `ServerGamePacketListenerImpl.handleRenameItem`: the guest's anvil
    /// takes the name (`AnvilMenu.setItemName`).
    pub(in crate::game) fn lan_station_rename(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        name: &str,
    ) {
        let anvil = self
            .guest_menus(lp, conn)
            .and_then(|p| p.station.as_ref())
            .is_some_and(|s| s.kind == StationKind::Anvil);
        if anvil {
            self.lan_station_op(lp, conn, None, |menu, env| {
                menu.rename(env, name);
            });
        }
    }

    /// The sounds the menu played, at the station (heard by everyone around,
    /// as `level.playSound(null, pos, ...)`), once per tick.
    pub(in crate::game::server_side) fn lan_station_sounds(&mut self, gs: &mut GuestStation) {
        let sounds = std::mem::take(&mut gs.menu.sounds);
        if sounds.is_empty() || gs.last_sound == self.common.ticks {
            return;
        }
        gs.last_sound = self.common.ticks;
        let at = gs.pos.map(|v| f64::from(v) + 0.5);
        // The menu's `lastSoundTime` lets one sound through per tick, however
        // many results a shift-click took.
        self.server_play_sound(sounds[0], at, 1.0, 1.0);
    }

    /// A click on the guest's station window; false for other windows.
    pub(in crate::game) fn lan_station_click(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        p: &play::ContainerClick,
    ) -> bool {
        let click = super::lan_pickup::click_of(p);
        self.lan_station_op_clicked(lp, conn, Some(p.container), Some(click), |menu, env| {
            let _ = menu.click(env, click.0, click.1, click.2);
        })
    }

    /// `ServerGamePacketListenerImpl.handleContainerButtonClick`:
    /// `clickMenuButton`, then `broadcastChanges` when the menu took it.
    pub(in crate::game) fn lan_station_button(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        window: i32,
        id: i32,
    ) {
        // Route to the active menu type's listeners. Only a validated `Slots::Block`
        // supplies the optional position and entity backing.
        let mod_menu = self.server.lan.as_ref().and_then(|host| {
            let g = host.hub.guest(conn)?;
            let menu = g.menu.as_ref().filter(|m| m.window == window)?;
            if !mod_api::__private::menu_listens(mod_api::HookId::MenuButton, &menu.registry_id) {
                return None;
            }
            let live = self.live_guest_view(lp, g);
            Some((
                menu.registry_id.clone(),
                g.menu_generation,
                match menu.slots {
                    sunrise_sim::lan::menu::Slots::Block(pos) => Some(pos),
                    _ => None,
                },
                !live.spectator
                    && menu.still_valid_for(&host.hub.loop_context, &lp.common.lv.world, &live),
                record_view(&self.server.players, lp, g.player)
                    .items
                    .carried
                    .clone(),
                g.uuid,
                g.entity_id,
            ))
        });
        if let Some((menu, menu_generation, backing, valid, mut carried, uuid, entity_id)) =
            mod_menu
        {
            if valid {
                // The clicking player's cursor stack (`clickMenuButton`'s
                // other half). Single player's own player is a guest of
                // its own host too (`lan.rs:165`), so this one path covers
                // both single player and a LAN guest.
                let original_carried = carried.clone();
                let backing = backing
                    .filter(|&pos| self.common.mod_menu_at(&lp.common, pos) == Some(menu.as_ref()));
                let block =
                    backing.map(|(x, y, z)| self.common.data_block_name(&lp.common, [x, y, z]));
                let mut accepted = false;
                self.native_menu_button_valid(lp, &menu, block.as_deref(), id, &mut accepted);
                if !accepted {
                    return;
                }
                let context = mod_api::item::menu::MenuButtonContext {
                    player: uuid,
                    player_entity_id: entity_id,
                    pos: backing.map(|(x, y, z)| [x, y, z]),
                    id,
                };
                // As that player: `native_acting_player` and `native_acting_id`
                // answer for the one who pressed.
                self.as_player(lp, conn, |game, lp| {
                    game.mod_menu_button(
                        lp,
                        &menu,
                        context,
                        block.as_deref(),
                        backing,
                        &mut carried,
                    )
                });
                if carried != original_carried
                    && let Some(host) = self.server.lan.as_mut()
                    && let Some(gi) = host.hub.guests.connection_index(conn)
                {
                    let guest = &host.hub.guests[gi];
                    let key = guest.player;
                    let same_menu = guest.menu_generation == menu_generation
                        && guest
                            .menu
                            .as_ref()
                            .is_some_and(|current| current.window == window);
                    let mut players =
                        ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
                    let player = players.parts(key).expect(NO_RECORD);
                    if same_menu && *player.items.carried == original_carried {
                        *player.items.carried = carried;
                        host.hub.sync_carried(gi, None, &mut players);
                    }
                }
            }
            return;
        }
        // LecternMenu's page buttons and Take Book.
        if self.lan_lectern_op(lp, conn, window, |menu, env| {
            menu.button(env, id);
        }) {
            return;
        }
        let identity = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| (g.uuid, g.name.clone()));
        let mut selected = false;
        let kind = self
            .guest_menus_mut(lp, conn)
            .and_then(|p| p.station.as_mut())
            .filter(|s| s.window == window)
            .map(|s| {
                if s.kind == StationKind::Stonecutter
                    && let Some(sent) = s.sent_data.first_mut()
                {
                    // The guest may have predicted a candidate the real stack cannot use.
                    *sent = None;
                }
                s.kind
            });
        self.lan_station_op(lp, conn, Some(window), |menu, env| {
            selected = menu.button(env, id);
        });
        if selected && let Some((player, name)) = identity {
            match kind {
                Some(StationKind::Loom) => {
                    self.native_player_loom_pattern_select(lp, player, &name, id);
                }
                Some(StationKind::Stonecutter) => {
                    self.native_player_stonecutter_recipe_select(lp, player, &name, id);
                }
                _ => {}
            }
        }
    }

    /// The whole station menu and its changed data slots for the client
    /// (`sendAllDataToRemote` / `broadcastChanges`).
    pub(in crate::game) fn lan_send_station(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        if self
            .server
            .lan
            .as_ref()
            .is_none_or(|host| !host.hub.guests.iter().any(|g| g.conn == conn))
        {
            return;
        }
        let Some((own_items, window, state, data, wide_cost)) =
            self.guest_menus_mut(lp, conn).and_then(|p| {
                let gs = p.station.as_mut()?;
                gs.state = (gs.state + 1) & 0x7FFF;
                let own = gs.menu.slot_count() - 36;
                let items: Vec<Option<ItemStack>> =
                    (0..own).map(|s| gs.menu.slot(s).cloned()).collect();
                let state = gs.state;
                // ContainerSetData's value is a short, so an anvil cost outside it follows on `sunrise:anvil_cost`.
                gs.sent_data.resize(gs.menu.data.len(), None);
                let mut data = Vec::new();
                let mut wide_cost = None;
                let anvil = gs.kind == StationKind::Anvil;
                let window = gs.window;
                for (k, &v) in gs.menu.data.iter().enumerate() {
                    if gs.sent_data[k] == Some(v) {
                        continue;
                    }
                    gs.sent_data[k] = Some(v);
                    let mut value = v as i16;
                    if anvil && k == 0 {
                        let synced = sunrise_protocol::anvil_cost::sync(v);
                        value = synced.short;
                        wide_cost = synced.wide;
                    }
                    data.push(C::ContainerSetData(play::ContainerSetData {
                        container: window,
                        id: k as i16,
                        value,
                    }));
                }
                Some((items, window, state, data, wide_cost))
            })
        else {
            return;
        };
        self.with_lan_records(lp, |host, players, _, _| {
            let gi = host.hub.guests.iter().position(|g| g.conn == conn)?;
            let mut items = own_items;
            let key = host.hub.guests[gi].player;
            let inventory = players.view(key).expect(NO_RECORD).items.inventory;
            items.extend((9..36).chain(0..9).map(|i| inventory[i].clone()));
            host.hub
                .send_menu_snapshot(gi, window, state, &items, players);
            let player = players.view(key).expect(NO_RECORD);
            host.hub.guests.update(gi, |g| g.inventory_told(player));
            for packet in data {
                host.hub.send_to(conn, &packet);
            }
            if let Some(cost) = wide_cost {
                host.hub.send_to(
                    conn,
                    &C::CustomPayload(sunrise_protocol::packets::configuration::CustomPayload {
                        channel: sunrise_protocol::anvil_cost::CHANNEL.into(),
                        data: sunrise_protocol::anvil_cost::encode(
                            sunrise_protocol::anvil_cost::Cost { window, cost },
                        ),
                    }),
                );
            }
            Some(())
        });
    }

    pub(in crate::game) fn lan_station_removed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        window: Option<i32>,
        removal: super::lan_crafting::MenuRemoval,
    ) -> bool {
        // A lectern's menu keeps nothing of its own (the book is the block entity's).
        let Some(host) = self.server.lan.as_ref() else {
            return false;
        };
        let lectern = conn_player_mut(&mut self.server.players, &mut lp.pl, host, conn)
            .and_then(|p| p.lectern.take_if(|l| window.is_none_or(|w| l.window == w)));
        if let Some(lectern) = lectern {
            // AbstractContainerMenu.removed: the carried stack goes back.
            if let Some(gi) = host.hub.guests.connection_index(conn)
                && let Some(carried) = self.close_guest_menu_cursor(lp, gi, lectern.window)
            {
                if removal.drops_items() {
                    self.drop_guest_items_retained(lp, conn, vec![carried]);
                } else {
                    self.lan_place_back(lp, gi, vec![carried]);
                }
            }
            if window.is_some() {
                return true;
            }
        }
        let Some(gs) = self
            .guest_menus_mut(lp, conn)
            .and_then(|p| p.station.take_if(|s| window.is_none_or(|w| s.window == w)))
        else {
            return false;
        };
        let Some(host) = self.server.lan.as_mut() else {
            return true;
        };
        let Some(gi) = host.hub.guests.connection_index(conn) else {
            return true;
        };
        let carried = self.close_guest_menu_cursor(lp, gi, gs.window);
        let inputs = station_inputs(&gs);
        if removal.drops_items() {
            let stacks: Vec<_> = carried.into_iter().chain(inputs).collect();
            if !stacks.is_empty() {
                self.drop_guest_items_retained(lp, conn, stacks);
            }
        } else if gs.kind == StationKind::Beacon {
            // BeaconMenu.removed drops the payment (player.drop).
            let carried: Vec<_> = carried.into_iter().collect();
            if !carried.is_empty() {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.lan_place_back(lp, gi, carried);
                }));
                if let Err(payload) = res {
                    if !inputs.is_empty()
                        && let Some(host) = self.server.lan.as_mut()
                    {
                        host.hub
                            .requeue_closed_processing_inputs(conn, inputs, true);
                    }
                    std::panic::resume_unwind(payload);
                }
            }
            if !inputs.is_empty() {
                self.drop_guest_items_retained(lp, conn, inputs);
            }
        } else {
            self.lan_place_back(lp, gi, carried.into_iter().chain(inputs).collect());
        }
        true
    }

    /// `BeaconBlockEntity.dataAccess`: the pyramid's levels and the powers
    /// (`BeaconMenu.encodeEffect`: the `mob_effect` id + 1, 0 for none).
    pub(in crate::game::server_side) fn beacon_data(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> [i32; 3] {
        let Some(BlockEntity::Beacon(b)) = lp
            .common
            .lv
            .world
            .block_entities
            .get(&(pos[0], pos[1], pos[2]))
        else {
            return [0; 3];
        };
        let encode = |e: &Option<String>| {
            e.as_deref()
                .and_then(|n| {
                    self.server
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.registry_id("minecraft:mob_effect", n))
                })
                .map_or(0, |id| id + 1)
        };
        [b.levels, encode(&b.primary), encode(&b.secondary)]
    }

    /// `ServerGamePacketListenerImpl.handleSetBeaconPacket`: the guest's
    /// beacon menu takes the powers (`BeaconMenu.updateEffects`), and they
    /// become the block entity's (`dataAccess.set`: the power_select sound
    /// while the beam is up).
    pub(in crate::game) fn lan_station_beacon(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        primary: Option<i32>,
        secondary: Option<i32>,
    ) {
        let Some(pos) = self
            .guest_menus(lp, conn)
            .and_then(|p| p.station.as_ref())
            .filter(|s| s.kind == StationKind::Beacon)
            .map(|s| s.pos)
        else {
            return;
        };
        let Some((player, name)) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().find(|g| g.conn == conn))
            .map(|g| (g.uuid, g.name.clone()))
        else {
            return;
        };
        // An id the registry doesn't have fails the packet's codec.
        let mut powers: [Option<(i32, String)>; 2] = [None, None];
        for (k, id) in [primary, secondary].into_iter().enumerate() {
            if let Some(id) = id {
                let Some(name) = self
                    .server
                    .lan
                    .as_ref()
                    .and_then(|host| host.hub.registry_name("minecraft:mob_effect", id))
                else {
                    return;
                };
                powers[k] = Some((id, name.to_owned()));
            }
        }
        let data = self.beacon_data(lp, pos);
        let mut updated = None;
        self.lan_station_op(lp, conn, None, |menu, env| {
            menu.data.copy_from_slice(&data);
            let power = |k: usize| powers[k].as_ref().map(|(id, n)| (*id, n.as_str()));
            updated = Some(menu.beacon_update(env, power(0), power(1)));
        });
        // handleSetBeaconPacket: effects the beacon can't give, or no payment, disconnect.
        if updated == Some(false)
            && let Some(host) = self.server.lan.as_mut()
        {
            let name = host
                .hub
                .guests
                .iter()
                .find(|g| g.conn == conn)
                .map(|g| g.name.clone());
            eprintln!(
                "Player {} tried to set invalid beacon effects",
                name.unwrap_or_default()
            );
            host.hub.kick(
                conn,
                sunrise_protocol::text::translatable("multiplayer.disconnect.generic", &[]),
            );
        }
        if updated != Some(true) {
            return;
        }
        // Menu validation accepted these registry ids; convert once at the packet boundary.
        let [primary_key, secondary_key] = powers.each_ref().map(|power| {
            power.as_ref().map(|(_, id)| {
                let def = sunrise_level::brewing::effect(id).expect("validated beacon effect");
                mod_api::__private::effect_key_by_index(def.index)
                    .expect("effects resolved at load")
            })
        });
        let [primary, secondary] = powers.map(|p| p.map(|(_, n)| n));
        let mut select_sound = false;
        if let Some(BlockEntity::Beacon(b)) = lp
            .common
            .lv
            .world
            .block_entities
            .get_mut(&(pos[0], pos[1], pos[2]))
        {
            b.primary = primary.clone();
            b.secondary = secondary.clone();
            select_sound = !b.sections.is_empty();
        }
        self.native_player_change_beacon_effect(lp, player, &name, pos, primary_key, secondary_key);
        if select_sound {
            self.beacon_sound(pos, "minecraft:block.beacon.power_select");
        }
        lp.common
            .lv
            .world
            .modified
            .insert((pos[0] >> 4, pos[2] >> 4));
    }

    /// `ServerPlayer.doTick`'s `stillValid`: a guest's station closes once its
    /// block is gone or the guest is out of reach (`isWithinBlockInteractionRange(pos, 4)`).
    pub(in crate::game) fn lan_station_tick_one(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        self.lan_lectern_tick_one(lp, conn);
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let Some(g) = host
            .hub
            .guest(conn)
            .filter(|g| host.hub.here(lp.lv.hub_level(), g))
        else {
            return;
        };
        let Some(gs) = conn_player(&self.server.players, &lp.pl, host, conn)
            .and_then(|p| p.menus.station.as_ref())
        else {
            return;
        };
        let (window, beacon, pos) = (gs.window, gs.kind == StationKind::Beacon, gs.pos);
        let invalid = !self.lan_station_valid(lp, g, gs);
        if invalid {
            self.reply_menu_click(
                lp,
                conn,
                sunrise_gameplay_common::game::lan_menu_data::ClickReply::Close(window),
            );
        } else if beacon {
            // The beacon's data slots follow its block entity.
            let data = self.beacon_data(lp, pos);
            if let Some(gs) = self
                .guest_menus_mut(lp, conn)
                .and_then(|p| p.station.as_mut())
                && gs.kind == StationKind::Beacon
                && gs.menu.data[..] != data[..]
            {
                gs.menu.data.copy_from_slice(&data);
                self.lan_send_station(lp, conn);
            }
        }
    }
}

impl ServerGame<'_> {
    /// The guests' lecterns each tick: `stillValid` (the block entity, its
    /// book, the reach) closes them, and `broadcastChanges` sends a book or
    /// page another player changed.
    fn lan_lectern_tick_one(&mut self, lp: &mut crate::game::server_side::ServerTurn, conn: u32) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let Some((window, key)) = conn_player(&self.server.players, &lp.pl, host, conn)
            .and_then(|p| p.lectern.as_ref())
            .map(|l| (l.window, l.key))
        else {
            return;
        };
        let Some(g) = host
            .hub
            .guest(conn)
            .filter(|g| host.hub.here(lp.lv.hub_level(), g))
        else {
            return;
        };
        if self.lan_lectern_valid(lp, g, key) {
            self.lan_send_lectern(lp, conn, false);
        } else {
            self.reply_menu_click(
                lp,
                conn,
                sunrise_gameplay_common::game::lan_menu_data::ClickReply::Close(window),
            );
        }
    }
}

/// What `clearContainer` gives back from a station's menu.
pub(in crate::game) fn station_inputs(gs: &GuestStation) -> Vec<ItemStack> {
    menu_of(gs.kind)
        .map(|(_, _, inputs)| inputs.filter_map(|s| gs.menu.slot(s).cloned()).collect())
        .unwrap_or_default()
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::api_values_common::ApiValuesCommonGameExt1 as _;

use sunrise_gameplay_common::game::bookshelves_common::BookshelvesCommonGameExt1 as _;

#[cfg(test)]
mod enchant_turn_tests {
    use crate::game::server_side::native_guest_turn_tests::with_guests;
    use sunrise_gameplay_common::game::stations_common::{Kind as StationKind, Station};
    use sunrise_items::items::ItemStack;
    use sunrise_sim::lan::PlayerBodies as _;

    /// #6716: an enchant whose guest turn is refused (here, the guest is already in a turn)
    /// commits nothing: the item, the lapis and the seed stay. Outside a turn the same click
    /// commits.
    #[test]
    #[ignore = "daily"]
    fn a_refused_guest_turn_commits_no_enchant() {
        sunrise_gameplay_common::game::in_own_process(
            "game::server_side::lan_stations::enchant_turn_tests::a_refused_guest_turn_commits_no_enchant",
            || {
                with_guests(|game| {
                    game.with_turn(|game, lp| {
                        lp.common.lv.world.chunks.insert(
                            (0, 0),
                            std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                        );
                        let table = game
                            .common
                            .pack
                            .assets
                            .registry
                            .default_state("minecraft:enchanting_table")
                            .unwrap();
                        lp.common.lv.world.set(1, 64, 1, table).unwrap();
                        assert!(game.lan_open_station(
                            lp,
                            12,
                            &Station::new(StationKind::Enchanting, [1, 64, 1])
                        ));
                        let mut gs = game
                            .guest_menus_mut(lp, 12)
                            .unwrap()
                            .station
                            .take()
                            .unwrap();
                        let sword = ItemStack::new("minecraft:diamond_sword", 1);
                        let lapis = ItemStack::new("minecraft:lapis_lazuli", 3);
                        gs.menu.load_slot(0, Some(sword.clone()));
                        gs.menu.load_slot(1, Some(lapis.clone()));
                        gs.menu.data[0] = 1;
                        let gi = game.guest_index(12).unwrap();
                        let seed = |game: &crate::game::ServerGame<'_>| {
                            let key = game.server.lan.as_ref().unwrap().hub.guests[gi].player;
                            game.server.players.get(key).unwrap().server.data.xp_seed
                        };
                        let before = seed(game);
                        let offers = gs.menu.data.clone();

                        // The guest's own turn is active, so the enchant's turn is refused.
                        game.as_player(lp, 12, |game, lp| game.lan_enchant(lp, gi, &mut gs, 0))
                            .expect("the outer turn");
                        assert_eq!(gs.menu.slot(0), Some(&sword), "the item stays");
                        assert_eq!(gs.menu.slot(1), Some(&lapis), "the lapis stays");
                        assert_eq!(seed(game), before, "the seed stays");
                        assert_eq!(gs.menu.data, offers, "the offers stay");

                        game.lan_enchant(lp, gi, &mut gs, 0);
                        assert!(
                            gs.menu.slot(0).is_some_and(|item| item != &sword),
                            "outside a turn the enchant commits"
                        );
                        assert_ne!(seed(game), before, "and the seed moves on");
                    });
                });
            },
        );
    }

    /// #6705: `Player.onEnchantmentPerformed` draws the next seed from the player's own random,
    /// not the world's: after an enchant the guest's seed is its body stream's next draw, and
    /// that stream has moved on by exactly the one draw.
    #[test]
    #[ignore = "daily"]
    fn an_enchant_draws_the_next_seed_from_the_players_own_random() {
        use sunrise_core::random::RandomSource as _;
        sunrise_gameplay_common::game::in_own_process(
            "game::server_side::lan_stations::enchant_turn_tests::an_enchant_draws_the_next_seed_from_the_players_own_random",
            || {
                with_guests(|game| {
                    game.with_turn(|game, lp| {
                        lp.common.lv.world.chunks.insert(
                            (0, 0),
                            std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                        );
                        let table = game
                            .common
                            .pack
                            .assets
                            .registry
                            .default_state("minecraft:enchanting_table")
                            .unwrap();
                        lp.common.lv.world.set(1, 64, 1, table).unwrap();
                        assert!(game.lan_open_station(
                            lp,
                            12,
                            &Station::new(StationKind::Enchanting, [1, 64, 1])
                        ));
                        let mut gs = game
                            .guest_menus_mut(lp, 12)
                            .unwrap()
                            .station
                            .take()
                            .unwrap();
                        let sword = ItemStack::new("minecraft:diamond_sword", 1);
                        gs.menu.load_slot(0, Some(sword.clone()));
                        gs.menu
                            .load_slot(1, Some(ItemStack::new("minecraft:lapis_lazuli", 3)));
                        gs.menu.data[0] = 1;
                        let gi = game.guest_index(12).unwrap();
                        let key = game.server.lan.as_ref().unwrap().hub.guests[gi].player;
                        let mut own = game
                            .server
                            .players
                            .body_view(key)
                            .unwrap()
                            .body
                            .motion()
                            .expect("the guest's body")
                            .random
                            .clone();
                        let expected = own.next_int();

                        game.lan_enchant(lp, gi, &mut gs, 0);
                        assert!(
                            gs.menu.slot(0).is_some_and(|item| item != &sword),
                            "enchanted"
                        );
                        assert_eq!(
                            game.server.players.get(key).unwrap().server.data.xp_seed,
                            expected,
                            "the player's own next draw"
                        );
                        let mut after = game
                            .server
                            .players
                            .body_view(key)
                            .unwrap()
                            .body
                            .motion()
                            .unwrap()
                            .random
                            .clone();
                        assert_eq!(
                            after.next_int(),
                            own.next_int(),
                            "its stream moved on by one"
                        );
                    });
                });
            },
        );
    }
}
