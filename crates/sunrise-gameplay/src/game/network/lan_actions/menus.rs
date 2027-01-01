use super::*;
use crate::game::server_side::acting_state::{BlockOpenClearance, entity_key_of};
use crate::game::server_side::players::ServerPlayers;
use std::cell::RefCell;
use sunrise_gameplay_common::game::transactions::WindowGuard;
use sunrise_sim::lan::{GuestView, PlayerRecords};

thread_local! {
    static DEFERRED_MENU_DROPS: RefCell<Option<Vec<(u32, Vec<sunrise_items::items::ItemStack>)>>> =
        const { RefCell::new(None) };
}

fn push_deferred_menu_drop(
    deferred: &mut Vec<(u32, Vec<sunrise_items::items::ItemStack>)>,
    conn: u32,
    items: Vec<sunrise_items::items::ItemStack>,
) {
    if items.is_empty() {
        return;
    }
    if let Some((last_conn, last_items)) = deferred.last_mut()
        && *last_conn == conn
    {
        last_items.extend(items);
    } else {
        deferred.push((conn, items));
    }
}

fn guest_view<'a>(
    guest: &'a sunrise_sim::lan::guest::Guest,
    players: &'a impl PlayerRecords,
) -> GuestView<'a> {
    let player = players
        .view(guest.player)
        .expect("a listed guest row has a reachable player record");
    GuestView { row: guest, player }
}

fn guest_spectator(guest: &sunrise_sim::lan::guest::Guest, players: &impl PlayerRecords) -> bool {
    players
        .mode_view(guest.player)
        .expect("a listed guest row has a reachable player record")
        .spectator()
}

impl crate::game::ServerGame<'_> {
    /// Finish the menu handoff after the guest's use. As in
    /// `ChestBlock.useWithoutItem`, the block has already decided its use
    /// result independently of what `ServerPlayer.openMenu` does.
    pub fn lan_open_container(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        pos: (i32, i32, i32),
    ) -> MenuOpen {
        self.lan_open_used_container(lp, conn, pos, None)
    }

    pub(in crate::game::server_side) fn lan_open_used_container(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        pos: (i32, i32, i32),
        clearance: Option<BlockOpenClearance>,
    ) -> MenuOpen {
        if pos.1 == sunrise_gameplay_common::game::minecarts::CART_KEY_Y {
            return self.lan_open_vehicle_container(lp, conn, pos);
        }
        self.block_open(lp, conn, pos, false, clearance).0
    }

    /// Install the block menu for a guest's use or a direct BlockEntityRef open.
    pub fn open_block_menu(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        pos: (i32, i32, i32),
    ) -> MenuOpen {
        self.block_open(lp, conn, pos, false, None).0
    }

    pub(in crate::game) fn authorize_block_use(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        pos: (i32, i32, i32),
    ) -> (MenuOpen, bool) {
        self.block_open(lp, conn, pos, true, None)
    }

    fn block_open(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        pos: (i32, i32, i32),
        from_use: bool,
        clearance: Option<BlockOpenClearance>,
    ) -> (MenuOpen, bool) {
        let mut locked = false;
        let result = self.block_open_inner(lp, conn, pos, from_use, clearance, &mut locked);
        (result, locked)
    }

    fn block_open_inner(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        pos: (i32, i32, i32),
        from_use: bool,
        clearance: Option<BlockOpenClearance>,
        refused_by_lock: &mut bool,
    ) -> MenuOpen {
        let state = lp.common.lv.world.block(pos.0, pos.1, pos.2);
        let generation = lp.common.lv.world.block_entities.generation(&pos);
        let pending_ender = super::ender_open::PendingEnderOpen::capture(&lp.common.lv, pos);
        let name = &self
            .common
            .res
            .facts()
            .get(lp.common.lv.world.block(pos.0, pos.1, pos.2))
            .name;
        let block = name.to_string();
        if self.chest_menu_blocked(lp, pos, &block) {
            return MenuOpen::Refused;
        }
        // A carrier transfer fence holds the container: nothing opens or is asked.
        if self.container_fenced(lp, pos) {
            return MenuOpen::Refused;
        }

        let (menu, slots) = if &**name == "minecraft:ender_chest" {
            // EnderChestBlock.useWithoutItem: the player's own inventory.
            ("minecraft:generic_9x3", Slots::Ender)
        } else if let Some(BlockEntity::Furnace(f)) = lp.common.lv.world.block_entities.get(&pos) {
            // AbstractFurnaceBlock.openContainer: FurnaceMenu, BlastFurnaceMenu, SmokerMenu.
            let menu = match f.kind.recipe_type() {
                "minecraft:blasting" => "minecraft:blast_furnace",
                "minecraft:smoking" => "minecraft:smoker",
                _ => "minecraft:furnace",
            };
            (menu, Slots::Block(pos))
        } else if let Some(BlockEntity::Crafter(_)) = lp.common.lv.world.block_entities.get(&pos) {
            // CrafterBlock.useWithoutItem: CrafterMenu over the block entity.
            ("minecraft:crafter_3x3", Slots::Block(pos))
        } else if let Some(BlockEntity::Brewing(_)) = lp.common.lv.world.block_entities.get(&pos) {
            // BrewingStandBlock.useWithoutItem: BrewingStandMenu.
            ("minecraft:brewing_stand", Slots::Block(pos))
        } else if let Some((other, right)) = self.common.chest_partner(&lp.common, pos) {
            // ChestBlock.combine: the right half's slots come first.
            let halves = if right {
                Slots::Double(pos, other)
            } else {
                Slots::Double(other, pos)
            };
            ("minecraft:generic_9x6", halves)
        } else if let Some(menu) = self.common.mod_menu_at(&lp.common, pos) {
            (menu, Slots::Block(pos))
        } else {
            let Some(BlockEntity::Chest(items)) = lp.common.lv.world.block_entities.get(&pos)
            else {
                return MenuOpen::NoProvider;
            };
            let menu = match items.len() {
                27 => "minecraft:generic_9x3",
                9 => "minecraft:generic_3x3",
                5 => "minecraft:hopper",
                _ => return MenuOpen::NoProvider,
            };
            (menu, Slots::Block(pos))
        };
        // A physical ender chest must have its live block entity: a
        // positionless ender menu is the only one that may bypass the
        // identity check (`PlayerEnderChestContainer.activeChest`). Refuse
        // before replacing the open menu, so a refusal keeps the old window.
        if !from_use && slots == Slots::Ender && generation.is_none() {
            return MenuOpen::Stale;
        }
        // The menu provider's getDisplayName: a container's custom name
        // (BaseContainerBlockEntity.getName) or its default name.
        let custom = |k: (i32, i32, i32)| self.common.block_name_plain(&lp.common, k);
        let title = match slots {
            Slots::Ender => sunrise_protocol::text::translatable("container.enderchest", &[]),
            Slots::Double(first, second) => sunrise_level::containers::double_chest_name(
                custom(first).as_deref(),
                custom(second).as_deref(),
            ),
            Slots::Block(k) => {
                // A mod block's container is named after its block
                // (`Block.getDescriptionId`).
                let key = match sunrise_level::containers::default_name_key(name) {
                    Some(key) => key.to_owned(),
                    None if self.common.mod_menu_at(&lp.common, k).is_some() => {
                        format!("block.{}", name.replace(':', "."))
                    }
                    None => return MenuOpen::NoProvider,
                };
                sunrise_level::containers::display_name(custom(k).as_deref(), &key)
            }
            // Opened by a mod (`open_menu`), never here.
            Slots::Native => return MenuOpen::NoProvider,
        };
        let Some(host) = self.server.lan.as_ref() else {
            return MenuOpen::Refused;
        };
        let players = ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
        if host
            .hub
            .guest(conn)
            .and_then(|g| slots.read(&lp.common.lv.world, guest_view(g, &players)))
            .is_none()
        {
            return MenuOpen::Refused;
        }
        // The block entity's createMenu: a shulker box opens a ShulkerBoxMenu
        // (not a 9x3 ChestMenu), whose slots refuse shulker boxes.
        let menu = match slots {
            Slots::Block(_) => sunrise_level::containers::block_menu_type(name).unwrap_or(menu),
            _ => menu,
        };
        // BaseContainerBlockEntity.createMenu (and a double chest's own menu
        // provider, which asks both halves) refuses a locked container with
        // `sendChestLockedNotifications`: the action bar names it and everyone
        // near hears the locked chest; no menu opens.
        let (spectator, hand) = host.hub.guest(conn).map_or((false, None), |g| {
            let player = guest_view(g, &players).player;
            (
                guest_spectator(g, &players),
                player
                    .items
                    .inventory
                    .get(player.selected)
                    .cloned()
                    .flatten(),
            )
        });
        let halves = match &slots {
            Slots::Double(first, second) => [Some(*first), Some(*second)],
            Slots::Block(k) => [Some(*k), None],
            _ => [None, None],
        };
        let Some((uuid, name)) = host.hub.guest(conn).map(|g| (g.uuid, g.name.clone())) else {
            return MenuOpen::Refused;
        };
        // A mod container's table waits for `RandomizableContainerBlockEntity.createMenu`;
        // a vanilla container's rolled in its block's use.
        let loot = matches!(slots, Slots::Block(k) if self.common.mod_menu_at(&lp.common, k).is_some()
            && self.block_loot_pending(lp, k));
        // RandomizableContainerBlockEntity.canOpen: no spectator while a table waits, before
        // the lock is asked; ServerPlayer.openMenu tells them in red on the action bar.
        if spectator && (loot || (from_use && self.block_loot_pending(lp, pos))) {
            let Some(host) = self.server.lan.as_ref() else {
                return MenuOpen::Refused;
            };
            let message =
                sunrise_game_data::text::Text::translate("container.spectatorCantOpen", &[])
                    .with_color(sunrise_game_data::text::RED);
            host.hub.send_to(
                conn,
                &C::SystemChat(play::SystemChat {
                    content: sunrise_sim::lan::data::component_nbt(&message.component()),
                    overlay: true,
                }),
            );
            return MenuOpen::Refused;
        }
        // A mod menu type only for a client that has it and negotiated the
        // `sunrise:menu_extra` opening layout: as `ServerPlayer.openMenu` with
        // no menu, nothing opens.
        let Some(host) = self.server.lan.as_ref() else {
            return MenuOpen::Refused;
        };
        let Some(guest) = host.hub.guest(conn) else {
            return MenuOpen::Refused;
        };
        if !guest.participates_in_player_simulation()
            || guest.disconnect_pending
            || !sunrise_level::containers::menu_reaches(&guest.brand, menu)
        {
            return MenuOpen::Refused;
        }
        let sends_menu_extra =
            matches!(slots, Slots::Block(k) if self.common.mod_menu_at(&lp.common, k).is_some());
        let required_rev = if let Some(kind) = sunrise_level::containers::mod_menu_type(menu) {
            if !kind.player_inventory || kind.slots == 0 {
                sunrise_protocol::menu_extra::LIVE_DATA_REVISION
            } else {
                1
            }
        } else if sends_menu_extra || !menu.starts_with("minecraft:") {
            1
        } else {
            0
        };
        if guest.sender.menu_extra_rev < required_rev {
            return MenuOpen::Refused;
        }
        let authorized = clearance.is_some_and(|clearance| {
            clearance.pos == pos
                && clearance.menu == menu
                && clearance.state == state
                && (clearance.generation == generation
                    || (slots == Slots::Ender && clearance.generation.is_none()))
        });
        if clearance.is_some_and(|clearance| clearance.pos == pos) && !authorized {
            return MenuOpen::Stale;
        }
        if !authorized {
            let identity = |lp: &crate::game::server_side::ServerTurn| {
                [Some(pos), halves[0], halves[1]].map(|key| {
                    key.map(|key| {
                        (
                            lp.common.lv.world.block(key.0, key.1, key.2),
                            lp.common.lv.world.block_entities.generation(&key),
                        )
                    })
                })
            };
            let asked = identity(lp);
            let mut authorize = |game: &mut Self, lp: &mut crate::game::server_side::ServerTurn| {
                let mut locked = false;
                for key in halves.iter().flatten().copied() {
                    let mut check = game.container_locked_for(lp, key, spectator, hand.as_ref());
                    game.native_block_lock_check(
                        lp,
                        uuid,
                        &name,
                        [key.0, key.1, key.2],
                        &mut check,
                    );
                    locked |= check;
                }
                if identity(lp) != asked || game.chest_menu_blocked(lp, pos, &block) {
                    return MenuOpen::Stale;
                }
                if locked {
                    let Some(host) = game.server.lan.as_mut() else {
                        return MenuOpen::Refused;
                    };
                    host.hub.send_to(
                        conn,
                        &C::SystemChat(play::SystemChat {
                            content: sunrise_level::containers::locked_message(&title),
                            overlay: true,
                        }),
                    );
                    // `ChestBlock`: the double chest sounds between its halves, from
                    // the first one's centre plus half a block toward the other.
                    let at = match &slots {
                        Slots::Double(first, second) => [
                            f64::from(first.0)
                                + 0.5
                                + f64::from((second.0 - first.0).signum()) / 2.0,
                            f64::from(first.1) + 0.5,
                            f64::from(first.2)
                                + 0.5
                                + f64::from((second.2 - first.2).signum()) / 2.0,
                        ],
                        Slots::Block(k) => [
                            f64::from(k.0) + 0.5,
                            f64::from(k.1) + 0.5,
                            f64::from(k.2) + 0.5,
                        ],
                        _ => [0.0; 3],
                    };
                    let name = "minecraft:block.chest.locked";
                    game.send_level_sound(lp, LevelSound::new(name, at, 1.0, 1.0), None);
                    *refused_by_lock = true;
                    return MenuOpen::Refused;
                }
                match game.guest_may_open(lp, conn, menu, Some([pos.0, pos.1, pos.2])) {
                    Some(true) => {}
                    Some(false) => return MenuOpen::Cancelled,
                    None => return MenuOpen::Refused,
                }
                if identity(lp) != asked || game.chest_menu_blocked(lp, pos, &block) {
                    return MenuOpen::Stale;
                }
                MenuOpen::Opened
            };
            let outcome = if self.server.players.actor_conn() == Some(conn) {
                authorize(self, lp)
            } else {
                self.as_player(lp, conn, authorize)
                    .unwrap_or(MenuOpen::Refused)
            };
            if outcome != MenuOpen::Opened {
                return outcome;
            }
        }
        if from_use {
            self.server_record_block_open(lp, pos, menu);
            return MenuOpen::Opened;
        }
        let mut cancel = false;
        self.native_inventory_block_start(lp, uuid, &name, [pos.0, pos.1, pos.2], &mut cancel);
        if cancel {
            return MenuOpen::Refused;
        }
        // ServerPlayer.openMenu closes the menu that was open.
        let previous_window = self.server.lan.as_ref().and_then(|host| {
            super::super::native_menus::open_menu_of(host, &self.server.players, &lp.pl, conn)
                .map(|(window, ..)| window)
        });
        self.guest_replace_menu_then(
            lp,
            conn,
            false,
            |game, lp| {
                // `createMenu` of an admitted open: `unpackLootTable(player)` with the opener's own
                // state (their luck, `THIS_ENTITY` and advancements), then the menu reads the slots.
                if loot {
                    let roll = |game: &mut Self, lp: &mut crate::game::server_side::ServerTurn| {
                        let player = game.native_acting_player(lp);
                        game.unpack_loot(
                            lp,
                            sunrise_gameplay_common::game::container_loot_level::LootTarget::Block(
                                pos,
                            ),
                            player,
                        );
                    };
                    if game.server.players.actor_conn() == Some(conn) {
                        roll(game, lp);
                    } else if game.as_player(lp, conn, roll).is_none() {
                        return Err(MenuOpen::Refused);
                    }
                }
                let players =
                    ServerPlayers::new(&mut game.server.players, &mut lp.common.pl, &mut lp.pl);
                let Some(items) = game
                    .server
                    .lan
                    .as_ref()
                    .and_then(|host| host.hub.guest(conn))
                    .and_then(|g| slots.read(&lp.common.lv.world, guest_view(g, &players)))
                else {
                    return Err(MenuOpen::Refused);
                };
                // A mod menu type's block tells the client where it is, with what its
                // mod writes (`openMenu` with an extra-data writer); a stock menu
                // sends nothing more.
                let extra = match slots {
                    Slots::Block(k) if game.common.mod_menu_at(&lp.common, k).is_some() => {
                        let mut data = None;
                        game.native_menu_extra_data(
                            lp,
                            uuid,
                            menu,
                            &block,
                            [k.0, k.1, k.2],
                            &mut data,
                        );
                        Some(data.unwrap_or_default())
                    }
                    _ => None,
                };
                if lp.common.lv.world.block_entities.generation(&pos) != generation {
                    if let Some(container) = previous_window
                        && let Some(host) = game.server.lan.as_mut()
                        && super::super::native_menus::open_menu_of(
                            host,
                            &game.server.players,
                            &lp.pl,
                            conn,
                        )
                        .is_none()
                    {
                        host.hub
                            .send_to(conn, &C::ContainerClose(play::ContainerClose { container }));
                    }
                    return Err(MenuOpen::Stale);
                }
                let Some(gi) = game.guest_index(conn) else {
                    return Err(MenuOpen::Refused);
                };
                // Park the opener's window-0 cursor and build the first contents from
                // their inventory, even when an open through BlockEntityRef runs in their turn.
                let mut window_refused = false;
                let Some((menu_generation, window)) =
                    game.with_lan_records(lp, |host, players, _, world| {
                        if host
                            .hub
                            .open_menu_window(
                                world,
                                conn,
                                menu,
                                title,
                                Some(pos),
                                slots,
                                items,
                                extra,
                                players,
                            )
                            .is_none()
                        {
                            window_refused = true;
                            return None;
                        }
                        host.hub.guests.update(gi, |g| {
                            let open = g.menu.as_mut().expect("the window was just installed");
                            open.opener_block = Some(block.into_boxed_str());
                            // `PlayerEnderChestContainer.activeChest`: the block entity
                            // this menu belongs to, checked for identity on each use.
                            if slots == Slots::Ender {
                                open.active_chest = generation;
                            }
                        });
                        let guest = host.hub.guest(conn)?;
                        Some((guest.menu_generation, guest.menu.as_ref()?.window))
                    })
                else {
                    if window_refused
                        && let Some(container) = previous_window
                        && let Some(host) = game.server.lan.as_ref()
                        && super::super::native_menus::open_menu_of(
                            host,
                            &game.server.players,
                            &lp.pl,
                            conn,
                        )
                        .is_none()
                    {
                        game.server
                            .lan
                            .as_mut()
                            .expect("the host was just read")
                            .hub
                            .send_to(conn, &C::ContainerClose(play::ContainerClose { container }));
                    }
                    return Err(MenuOpen::Refused);
                };
                let guard = WindowGuard {
                    conn,
                    window,
                    generation: menu_generation,
                };
                let ender = pending_ender
                    .filter(|_| slots == Slots::Ender)
                    .map(|pending| pending.pair(guard));
                Ok((guard, ender))
            },
            |game, lp, result| {
                let (guard, ender) = match result {
                    Ok(installed) => installed,
                    Err(refused) => return refused,
                };
                let menu_generation = guard.generation;
                // ChestMenu and ShulkerBoxMenu own startOpen, including an active ender chest.
                let partner = game.common.chest_other_half(&lp.common, pos);
                game.guest_container_opener(lp, conn, pos, partner, true);
                // A replaced chest or another level ends an ender open; nothing is rebuilt.
                if let Some(open) = ender {
                    let live = game.server.lan.as_ref().and_then(|host| {
                        let (window, ..) = super::super::native_menus::open_menu_of(
                            host,
                            &game.server.players,
                            &lp.pl,
                            conn,
                        )?;
                        Some(WindowGuard {
                            conn,
                            window,
                            generation: host.hub.guest(conn)?.menu_generation,
                        })
                    });
                    if !live.is_some_and(|live| open.holds(&lp.common.lv, live)) {
                        game.guest_replace_menu(lp, conn, true, |_, _| ());
                        return MenuOpen::Stale;
                    }
                }
                // The game-event listener can close or replace the installed menu.
                if game
                    .server
                    .lan
                    .as_ref()
                    .and_then(|host| host.hub.guest(conn))
                    .is_some_and(|guest| {
                        guest.menu.is_some() && guest.menu_generation == menu_generation
                    })
                {
                    game.player_menu_opening(lp, conn);
                }
                MenuOpen::Opened
            },
        )
    }

    /// `ContainerEntity.interactWithContainerVehicle` for a guest: the menu
    /// the vehicle's own `MenuProvider.createMenu` builds - three rows of a
    /// `ChestMenu` for a chest boat or a chest minecart, a `HopperMenu` for a
    /// hopper minecart - titled with the vehicle's name.
    pub(in crate::game) fn lan_open_vehicle_container(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        pos: (i32, i32, i32),
    ) -> MenuOpen {
        let vehicle_id = u32::try_from(pos.2).ok();
        let vehicle = vehicle_id.and_then(|id| entity_key_of(lp, id));
        let bodies = &lp.common.lv.bodies;
        let entity_type = if let Some(cart) = vehicle.and_then(|key| bodies.carts.get(key)) {
            cart.kind.id().to_owned()
        } else if let Some(boat) = vehicle.and_then(|key| bodies.boats.get(key)) {
            if !boat.chest {
                return MenuOpen::NoProvider;
            }
            boat.entity_type()
        } else {
            return MenuOpen::NoProvider;
        };
        // `createMenu` (ChestMenu.threeRows or a HopperMenu), and
        // `MenuProvider.getDisplayName`, the vehicle's name key.
        let Some((menu, _)) = sunrise_level::containers::vehicle_menu(&entity_type) else {
            return MenuOpen::NoProvider;
        };
        let title = sunrise_protocol::text::translatable(
            &sunrise_level::containers::vehicle_menu_name(&entity_type),
            &[],
        );
        let slots = Slots::Block(pos);
        let Some(host) = self.server.lan.as_ref() else {
            return MenuOpen::Refused;
        };
        // The mods may stop the menu; the click is spent. A fake player is
        // stopped here too: the stand-in the open staged leaves the level
        // through the close path, its items back on the vehicle, where a
        // later transfer finds them. A stand-in another guest's menu still
        // backs is not this use's to remove: the close is only for the one
        // nobody is looking at.
        let boat = vehicle.zip(vehicle_id).filter(|&(key, _)| {
            lp.common
                .lv
                .bodies
                .boats
                .get(key)
                .is_some_and(|boat| boat.chest)
        });
        let spectator_pending = boat.is_some_and(|(_, id)| {
            let players = crate::game::server_side::players::ServerPlayersRef::new(
                &self.server.players,
                &lp.common.pl,
                &lp.pl,
            );
            host.hub
                .guest(conn)
                .is_some_and(|g| guest_spectator(g, &players))
                && self.boat_loot_pending(lp, id)
        });
        let denied = if spectator_pending {
            // ServerPlayer.openMenu: the refused spectator's action bar, red.
            let message =
                sunrise_game_data::text::Text::translate("container.spectatorCantOpen", &[])
                    .with_color(sunrise_game_data::text::RED);
            host.hub.send_to(
                conn,
                &C::SystemChat(play::SystemChat {
                    content: sunrise_sim::lan::data::component_nbt(&message.component()),
                    overlay: true,
                }),
            );
            Some(MenuOpen::Refused)
        } else {
            match self.guest_may_open(lp, conn, menu, None) {
                Some(true) => None,
                Some(false) => Some(MenuOpen::Cancelled),
                None => Some(MenuOpen::Refused),
            }
        };
        if let Some(denied) = denied {
            let viewed = self.server.lan.as_ref().is_some_and(|host| {
                let level = lp.lv.hub_level();
                host.hub
                    .guests
                    .iter()
                    .filter(|g| host.hub.here(level, g))
                    .any(|g| {
                        g.menu
                            .as_ref()
                            .is_some_and(|m| m.slots == Slots::Block(pos))
                    })
            });
            if !viewed {
                self.close_cart_container(lp, pos);
            }
            return denied;
        }
        if let Some((key, id)) = boat
            && self.boat_loot_pending(lp, id)
        {
            self.unpack_boat_loot(lp, key, true);
            // Advancement rewards can remove the boat while generating its loot.
            if !lp.common.lv.bodies.boats.contains(key) {
                return MenuOpen::Stale;
            }
        }
        let players = ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
        let Some(items) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .and_then(|g| slots.read(&lp.common.lv.world, guest_view(g, &players)))
        else {
            return MenuOpen::Refused;
        };
        self.guest_replace_menu(lp, conn, false, |game, lp| {
            if game
                .with_lan_records(lp, |host, players, _, world| {
                    host.hub.open_menu_window(
                        world,
                        conn,
                        menu,
                        title,
                        Some(pos),
                        slots,
                        items,
                        None,
                        players,
                    )
                })
                .is_none()
            {
                return MenuOpen::Refused;
            }
            game.player_menu_opening(lp, conn);
            MenuOpen::Opened
        })
    }

    /// The guest's open container is closing (`AbstractContainerMenu.removed`):
    /// it no longer counts among the openers of the lid, and the lid's close
    /// sound is played for everyone around (`ChestBlockEntity.onClose`, a
    /// `playSound` with no player), the guest included, once the last opener
    /// has left.
    pub(in crate::game) fn guest_container_closed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        let openers = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .and_then(|guest| {
                let menu = guest.menu.as_ref()?;
                // A physical ender chest whose block entity was removed or replaced has
                // no opener here any more: retiring it must not decrement the replacement's
                // counter or play its close effects.
                if menu.slots == Slots::Ender && !menu.active_chest_valid(&lp.common.lv.world) {
                    return None;
                }
                let mut live = menu.live_opener_positions(&lp.common.lv.world);
                let first = live.next()?;
                Some(match live.next() {
                    Some(second) if menu.pos == Some(second) => (second, Some(first)),
                    second => (first, second),
                })
            });
        let Some((pos, partner)) = openers else {
            return;
        };
        #[cfg(test)]
        crate::game::server_side::players::failpoint::hit(
            crate::game::server_side::players::failpoint::At::ContainerClose,
        );
        self.guest_container_opener(lp, conn, pos, partner, false);
    }

    /// Closes whatever menu the guest has open, the way each `ContainerClose`
    /// does (`ServerPlayer.doCloseContainer`, `AbstractContainerMenu.removed`):
    /// the container's lid, a vehicle's stand-in (its items go back to the
    /// vehicle), the trade (written back to the villager), the crafting table,
    /// station and mount menus, and the cursor stack back to the inventory.
    /// Does not send a close packet or remove window 0: ordinary menu
    /// replacement keeps its cursor and crafting inputs. The guest's level
    /// must be the one in place.
    #[cfg(any(test, feature = "test-support"))]
    pub fn guest_close_all(&mut self, lp: &mut crate::game::server_side::ServerTurn, conn: u32) {
        self.guest_replace_menu(lp, conn, false, |_, _| ());
    }

    /// Finish removal before saving or exporting a live guest. Neither menu's
    /// cursor nor the inventory crafting grid is part of the saved player.
    pub(in crate::game) fn guest_close_menus_for_save(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) -> super::super::lan_menus::MenuOpenHold {
        self.journal_merchant_replacement(lp, conn);
        let hold = self.hold_menu_opens(lp, conn);
        self.guest_remove_menus(lp, conn, MenuRemoval::Live, false);
        self.lan_crafting_removed(lp, conn, Some(0), MenuRemoval::Live);
        hold
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_close_guest_menus_for_save(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        leaving: bool,
        before_finish: impl FnOnce(),
    ) {
        let hold = self.guest_close_menus_for_save(lp, conn);
        before_finish();
        if leaving {
            self.discard_menu_opens(lp, hold);
        } else {
            self.resume_menu_opens(lp, hold);
        }
    }

    pub(in crate::game) fn guest_replace_menu<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        tell: bool,
        open: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> R,
    ) -> R {
        self.guest_replace_menu_then(lp, conn, tell, open, |_, _lp, result| result)
    }

    fn guest_replace_menu_then<T, R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        tell: bool,
        install: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> T,
        notify: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn, T) -> R,
    ) -> R {
        self.journal_merchant_replacement(lp, conn);
        let hold = self.hold_menu_opens(lp, conn);
        self.guest_remove_menus(lp, conn, MenuRemoval::Live, tell);
        let installed = install(self, lp);
        let hold = self.release_empty_menu_open_hold(lp, hold);
        let result = notify(self, lp, installed);
        if let Some(hold) = hold {
            self.resume_menu_opens(lp, hold);
        }
        result
    }

    pub(in crate::game) fn close_guest_window(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        window: i32,
        generation: u64,
        tell: bool,
    ) {
        self.in_menu_owner_level(lp, conn, |game, lp| {
            if let Some(host) = game.server.lan.as_ref()
                && host.hub.guest(conn).is_some_and(|guest| {
                    guest.menu_generation == generation && !guest.disconnect_pending
                })
            {
                if window == 0 {
                    game.lan_crafting_removed(lp, conn, Some(0), MenuRemoval::Live);
                } else if super::super::native_menus::open_menu_of(
                    host,
                    &game.server.players,
                    &lp.pl,
                    conn,
                )
                .is_some_and(|(active, ..)| active == window)
                {
                    game.guest_replace_menu(lp, conn, tell, |_, _lp| ());
                }
            }
        });
    }

    pub(in crate::game) fn guest_remove_menus(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        removal: MenuRemoval,
        tell: bool,
    ) -> Option<i32> {
        if self
            .guest_menus(lp, conn)
            .is_some_and(|menus| menus.closing)
        {
            // Nested closes of the same instance belong to the outer close.
            return None;
        }
        let host = self.server.lan.as_ref()?;
        let gi = host.hub.guests.connection_index(conn)?;
        let guest = &host.hub.guests[gi];
        let generation = guest.menu_generation;
        let hub_menu = guest.menu.as_ref().map(|menu| (menu.window, menu.slots));
        let window =
            super::super::native_menus::open_menu_of(host, &self.server.players, &lp.pl, conn)
                .map(|(window, ..)| window)
                .or_else(|| hub_menu.map(|(window, _)| window));
        if let Some(container) = window {
            if let Some(menus) = self.guest_menus_mut(lp, conn) {
                menus.closing = true;
            }
            if tell && let Some(host) = self.server.lan.as_ref() {
                host.hub
                    .send_to(conn, &C::ContainerClose(play::ContainerClose { container }));
            }
        }

        // Separate clearing `closing` from destroying the window: only finalize `g.menu` after `remove_container_menu` extracts its stacks.
        let mut container_extracted = false;
        let callbacks = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // Player.remove removes the inventory menu before the open window.
            if removal != MenuRemoval::Live {
                self.lan_crafting_removed(lp, conn, Some(0), removal);
            }
            if let Some(gi) = self.guest_index(conn) {
                if removal.drops_items() {
                    self.guest_drop_carried(lp, gi);
                } else {
                    let returned: Vec<_> = self
                        .server
                        .lan
                        .as_mut()
                        .map(|host| host.hub.take_closed_menu_cursors(conn).collect())
                        .unwrap_or_default();
                    if !returned.is_empty() {
                        self.lan_place_back(lp, gi, returned);
                    }
                    let (to_return, to_drop) = self
                        .server
                        .lan
                        .as_mut()
                        .map(|host| host.hub.take_closed_processing_inputs(conn))
                        .unwrap_or_default();
                    if !to_return.is_empty() {
                        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            if let Some(gi) = self.guest_index(conn) {
                                self.lan_place_back(lp, gi, to_return);
                            }
                        }));
                        if let Err(payload) = res {
                            if !to_drop.is_empty()
                                && let Some(host) = self.server.lan.as_mut()
                            {
                                host.hub
                                    .requeue_closed_processing_inputs(conn, to_drop, true);
                            }
                            std::panic::resume_unwind(payload);
                        }
                    }
                    if !to_drop.is_empty() {
                        self.drop_guest_items_retained(lp, conn, to_drop);
                    }
                }
            }
            if let Some((window, slots)) = hub_menu {
                self.guest_container_closed(lp, conn);
                if let Slots::Block(key) = slots
                    && key.1 == sunrise_gameplay_common::game::minecarts::CART_KEY_Y
                {
                    self.close_guest_vehicle_menu(lp, conn, key);
                }
                // Returning a cursor and closing a container can call listeners that shift the guest list.
                if let Some((closed, removed)) = self.with_lan_records(lp, |host, players, _, _| {
                    host.hub.remove_container_menu(conn, window, players)
                }) {
                    container_extracted = true;
                    self.settle_closed_hub_menu(lp, conn, closed, removal);
                    if let Some(removed) = removed {
                        self.deliver_menu_removed(lp, removed);
                    }
                }
            }
            self.lan_merchant_removed(lp, conn, window, removal);
            self.lan_crafting_removed(lp, conn, window, removal);
            self.lan_station_removed(lp, conn, window, removal);
            self.lan_mount_removed(lp, conn, window);
            // `PlayerContainerEvent.Close`, after the menu's `removed` and before `containerMenu = inventoryMenu`.
            if let Some(window) = window {
                self.player_menu_closing(lp, conn, window, generation);
            }
        }));
        if container_extracted && let Some(host) = self.server.lan.as_mut() {
            host.hub.finish_close_container(conn, generation);
        }
        if let Some(menus) = self.guest_menus_mut(lp, conn) {
            menus.closing = false;
        }
        if let Err(payload) = callbacks {
            std::panic::resume_unwind(payload);
        }
        window
    }

    /// Runs a menu-event drain pass, holding cross-dimension drop deferrals aside until the pass exits or unwinds.
    pub(in crate::game) fn with_deferred_menu_drop_pass<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        run: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> R,
    ) -> R {
        let prev = DEFERRED_MENU_DROPS.with(|slot| slot.borrow_mut().replace(Vec::new()));
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(self, lp)));
        let deferred = DEFERRED_MENU_DROPS.with(|slot| {
            let mut slot = slot.borrow_mut();
            let current = std::mem::replace(&mut *slot, prev).unwrap_or_default();
            if let Some(outer) = slot.as_mut() {
                for (conn, items) in current {
                    push_deferred_menu_drop(outer, conn, items);
                }
                Vec::new()
            } else {
                current
            }
        });
        if !deferred.is_empty()
            && let Some(host) = self.server.lan.as_mut()
        {
            for (conn, items) in deferred {
                host.hub.requeue_closed_processing_inputs(conn, items, true);
            }
        }
        match res {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    fn defer_unentered_guest_drop(
        &mut self,
        conn: u32,
        items: Vec<sunrise_items::items::ItemStack>,
    ) {
        if items.is_empty() {
            return;
        }
        let requeue = DEFERRED_MENU_DROPS.with(|slot| {
            let mut slot = slot.borrow_mut();
            if let Some(deferred) = slot.as_mut() {
                push_deferred_menu_drop(deferred, conn, items);
                None
            } else {
                Some(items)
            }
        });
        if let Some(items) = requeue
            && let Some(host) = self.server.lan.as_mut()
        {
            host.hub.requeue_closed_processing_inputs(conn, items, true);
        }
    }

    pub(in crate::game) fn drop_guest_items_retained(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        stacks: Vec<sunrise_items::items::ItemStack>,
    ) {
        let mut remaining = stacks.into_iter();
        while let Some(stack) = remaining.next() {
            let mut deferred_unentered = None;
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let Some(gi) = self.guest_index(conn) else {
                    return;
                };
                let guest_dim = self
                    .server
                    .lan
                    .as_ref()
                    .and_then(|host| host.hub.guests.get(gi))
                    .and_then(|g| sunrise_gameplay_common::game::Dim::try_from_id(&g.dimension));
                if let Some(dim) = guest_dim
                    && dim != lp.common.lv.dim()
                {
                    let mut pending = Some(stack);
                    if let Some(id) =
                        crate::game::server_side::levels::LevelId::loaded(lp, self, dim)
                    {
                        let entered = self.run_in_level(lp, id, |g, lp| {
                            if let Some(gi) = g.guest_index(conn)
                                && let Some(item) = pending.take()
                            {
                                g.drop_guest_items(lp, gi, vec![item]);
                            }
                        });
                        if entered.is_err() {
                            deferred_unentered = pending.take();
                        }
                    } else {
                        deferred_unentered = pending.take();
                    }
                    return;
                }
                self.drop_guest_items(lp, gi, vec![stack]);
            }));
            if let Some(item) = deferred_unentered {
                let mut batch = vec![item];
                batch.extend(remaining);
                self.defer_unentered_guest_drop(conn, batch);
                return;
            }
            if let Err(payload) = res {
                let rest: Vec<_> = remaining.collect();
                if !rest.is_empty()
                    && let Some(host) = self.server.lan.as_mut()
                {
                    host.hub.requeue_closed_processing_inputs(conn, rest, true);
                }
                std::panic::resume_unwind(payload);
            }
        }
    }

    /// `AbstractContainerMenu.removed` for a detached hub window; retains remaining processing inputs on unwind so no extracted stack is dropped.
    pub(in crate::game) fn settle_closed_hub_menu(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        closed: sunrise_sim::lan::containers::ClosedHubMenu,
        removal: MenuRemoval,
    ) {
        let carried: Vec<_> = closed.carried.into_iter().collect();
        let mut processing = closed.processing_inputs;
        if !carried.is_empty() {
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if removal.drops_items() {
                    self.drop_guest_items_retained(lp, conn, carried);
                } else if let Some(gi) = self.guest_index(conn) {
                    self.lan_place_back(lp, gi, carried);
                }
            }));
            if let Err(payload) = res {
                if !processing.is_empty()
                    && let Some(host) = self.server.lan.as_mut()
                {
                    host.hub.requeue_closed_processing_inputs(
                        conn,
                        std::mem::take(&mut processing),
                        removal.drops_items(),
                    );
                }
                std::panic::resume_unwind(payload);
            }
        }
        if !processing.is_empty() {
            if removal.drops_items() {
                self.drop_guest_items_retained(lp, conn, processing);
            } else if let Some(gi) = self.guest_index(conn) {
                self.lan_place_back(lp, gi, processing);
            }
        }
    }

    /// `ContainerEntity`'s `Container.stopOpen` when a vehicle menu closes
    /// (`AbstractChestBoat.stopOpen` / `MinecartChest.stopOpen`): the menu's
    /// slots go back to the vehicle, the shared placeholder leaves
    /// `world.block_entities`, and CONTAINER_CLOSE fires at the vehicle with
    /// the closing player as the source. A hopper minecart keeps
    /// `Container.stopOpen`'s no-op. Called by the close packet and by the
    /// `ServerPlayer.tick` reach/destroyed close.
    pub(in crate::game) fn close_guest_vehicle_menu(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        key: (i32, i32, i32),
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let other_viewers = sunrise_gameplay_common::game::CommonGame::vehicle_has_other_viewers(
            lp.common.pl.container,
            &host.hub.guests,
            Some(conn),
            key,
        );
        self.common.store_cart_items(&mut lp.common, key);
        if !other_viewers {
            lp.common.lv.world.block_entities.remove(&key);
        }
        let lv = &lp.common.lv;
        let vehicle = u32::try_from(key.2)
            .ok()
            .and_then(|id| entity_key_of(lp, id));
        let at = vehicle.and_then(|vehicle| {
            let position = lv.store.base(vehicle)?.position();
            let at = [position.x, position.y, position.z];
            if lv.bodies.boats.contains(vehicle) {
                Some(at)
            } else {
                let cart = lv.bodies.carts.get(vehicle)?;
                (cart.kind == sunrise_gameplay_common::game::minecarts::CartKind::Chest)
                    .then_some(at)
            }
        });
        if let Some(at) = at {
            let players = crate::game::server_side::players::ServerPlayersRef::new(
                &self.server.players,
                &lp.common.pl,
                &lp.pl,
            );
            let spect = self
                .server
                .lan
                .as_ref()
                .and_then(|host| host.hub.guest(conn))
                .is_some_and(|g| guest_spectator(g, &players));
            let ctx = sunrise_level::sculk::Context {
                source: Some(sunrise_sim::mobs::Who::Player.into()),
                spectator: spect,
                targetable: !spect,
                living: true,
                player: true,
                ..Default::default()
            };
            self.post_game_event(lp, "minecraft:container_close", at, ctx);
        }
    }

    /// `ServerPlayer.closeContainer`: the client is told to close each window first, and
    /// then every menu the guest has open closes through `guest_close_all` (the lid,
    /// stand-ins, the cursor stack back to the inventory, `PlayerContainerEvent.Close`), once.
    pub(in crate::game) fn guest_close_menus_and_tell(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        if let Some(window) = self.server.lan.as_ref().and_then(|host| {
            super::super::native_menus::open_menu_of(host, &self.server.players, &lp.pl, conn)
                .map(|(window, ..)| window)
        }) {
            self.reply_menu_click(
                lp,
                conn,
                sunrise_gameplay_common::game::lan_menu_data::ClickReply::Close(window),
            );
        }
    }

    pub(in crate::game) fn guest_close_menus(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        removal: MenuRemoval,
    ) {
        let hold = self.hold_menu_opens(lp, conn);
        self.guest_remove_menus(lp, conn, removal, true);
        self.resume_menu_opens(lp, hold);
    }
}

#[cfg(test)]
mod menu_close_unwind_tests {
    use super::MenuRemoval;
    use crate::game::server_side::native_guest_turn_tests::with_resident_guests;
    use crate::game::server_side::players::failpoint::{self, At};
    use sunrise_core::nbt::Tag;
    use sunrise_items::items::ItemStack;
    use sunrise_level::chunk::block_entity::BlockEntity;
    use sunrise_level::containers::{mod_menu_type, with_mod_menu_types};
    use sunrise_sim::lan::{PlayerRecords as _, menu::Slots};

    /// The resident guests with an `item_toss` listener, so a drop enters `native_item_toss`.
    fn with_toss_listened_guests(test: impl FnOnce(&mut crate::game::ServerGame<'_>)) {
        use mod_api::{Flow, Hooks, ItemTossEvent, ModEntry, ServerHost};

        struct Listener;
        #[mod_api::__subscriptions]
        impl Hooks for Listener {
            fn item_toss(&self, _: &mut dyn ServerHost, _: &mut ItemTossEvent) -> Flow {
                Flow::Continue
            }
        }
        let mods = vec![ModEntry::new("item-toss-listener", Box::new(Listener))];
        mod_platform::testing::with_mods(mods.into(), || with_resident_guests(test));
    }

    #[test]
    #[ignore = "daily"]
    fn guest_remove_menus_preserves_unextracted_window_when_container_close_event_unwinds() {
        with_resident_guests(|game| {
            game.with_turn(|game, lp| {
                let pos = (1, 64, 1);
                let chest = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:chest")
                    .unwrap();
                lp.common.lv.world.set(pos.0, pos.1, pos.2, chest).unwrap();
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert(pos, BlockEntity::Chest(vec![None; 27]));
                let (conn, key) = {
                    let host = game.server.lan.as_mut().unwrap();
                    let conn = host.hub.guests[0].conn;
                    let key = host.hub.guests[0].player;
                    host.hub
                        .open_menu_window(
                            &lp.common.lv.world,
                            conn,
                            "minecraft:generic_9x3",
                            Tag::String("Chest".into()),
                            Some(pos),
                            Slots::Block(pos),
                            vec![None; 27],
                            None,
                            &mut game.server.players,
                        )
                        .unwrap();
                    (conn, key)
                };
                game.guest_container_opener(lp, conn, pos, None, true);
                let cursor = ItemStack::new("minecraft:diamond", 5);
                *game.server.players.parts(key).unwrap().items.carried = Some(cursor.clone());

                failpoint::arm(
                    At::ContainerClose,
                    "container_close unwind before extraction",
                );
                let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    game.guest_remove_menus(lp, conn, MenuRemoval::Live, false);
                }));
                assert!(unwound.is_err());
                assert!(!game.guest_menus(lp, conn).is_some_and(|m| m.closing));
                let menu = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(conn)
                    .unwrap()
                    .menu
                    .as_ref()
                    .expect("unextracted window stays open on pre-extraction unwind");
                assert!(!menu.removed);
                assert_eq!(
                    *game.server.players.view(key).unwrap().items.carried,
                    Some(cursor)
                );

                game.guest_remove_menus(lp, conn, MenuRemoval::Live, false);
                assert!(
                    game.server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guest(conn)
                        .unwrap()
                        .menu
                        .is_none()
                );
                assert!(
                    game.server
                        .players
                        .view(key)
                        .unwrap()
                        .items
                        .inventory
                        .iter()
                        .flatten()
                        .any(|stack| {
                            stack.item.as_ref() == "minecraft:diamond" && stack.count == 5
                        })
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_remove_menus_retains_processing_inputs_when_cursor_overflow_unwinds() {
        const MENU: &str = "minecraft:anvil";
        with_mod_menu_types(
            [(
                MENU.into(),
                "test".into(),
                2,
                0,
                vec![1],
                vec![0],
                None,
                None,
                true,
                Some(vec![64, 64]),
            )],
            || {
                let kind = mod_menu_type(MENU).unwrap();
                with_toss_listened_guests(|game| {
                    game.with_turn(|game, lp| {
                        let input = ItemStack::new("minecraft:diamond", 3);
                        let cursor = ItemStack::new("minecraft:emerald", 1);
                        let (conn, key) = {
                            let host = game.server.lan.as_mut().unwrap();
                            let conn = host.hub.guests[0].conn;
                            let key = host.hub.guests[0].player;
                            host.hub
                                .open_menu_window_at(
                                    conn,
                                    MENU,
                                    Tag::String("Proc".into()),
                                    None,
                                    Slots::Native,
                                    vec![Some(input.clone()), None],
                                    None,
                                    Some(kind),
                                    None,
                                    &mut game.server.players,
                                )
                                .unwrap();
                            (conn, key)
                        };
                        {
                            let parts = game.server.players.parts(key).unwrap();
                            for slot in parts.items.inventory.iter_mut() {
                                *slot = Some(ItemStack::new("minecraft:cobblestone", 64));
                            }
                            *parts.items.carried = Some(cursor);
                        }

                        failpoint::arm(At::ItemToss, "item_toss unwind during cursor overflow");
                        let unwound =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                game.guest_remove_menus(lp, conn, MenuRemoval::Live, false);
                            }));
                        assert!(unwound.is_err());
                        assert!(!game.guest_menus(lp, conn).is_some_and(|m| m.closing));
                        assert!(
                            game.server
                                .lan
                                .as_ref()
                                .unwrap()
                                .hub
                                .guest(conn)
                                .unwrap()
                                .menu
                                .is_none()
                        );
                        let (to_return, to_drop) = game
                            .server
                            .lan
                            .as_mut()
                            .unwrap()
                            .hub
                            .take_closed_processing_inputs(conn);
                        assert_eq!(to_return, vec![input]);
                        assert!(to_drop.is_empty());
                    });
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn guest_remove_menus_killed_and_replay_retain_unattempted_suffix_on_drop_unwinds() {
        with_toss_listened_guests(|game| {
            game.with_turn(|game, lp| {
                let first = ItemStack::new("minecraft:diamond", 1);
                let second = ItemStack::new("minecraft:emerald", 2);
                let third = ItemStack::new("minecraft:gold_ingot", 3);
                let conn = {
                    let host = game.server.lan.as_mut().unwrap();
                    let conn = host.hub.guests[0].conn;
                    host.hub.requeue_closed_processing_inputs(
                        conn,
                        vec![first, second, third.clone()],
                        true,
                    );
                    conn
                };

                failpoint::arm(At::ItemToss, "item_toss unwind during drop settlement");
                let first_unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    game.guest_remove_menus(lp, conn, MenuRemoval::Killed, false);
                }));
                assert!(first_unwind.is_err());

                failpoint::arm(At::ItemToss, "item_toss unwind during drop settlement");
                let replay_unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    game.run_native_menu_events(lp);
                }));
                assert!(replay_unwind.is_err());

                let (to_return, to_drop) = game
                    .server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .take_closed_processing_inputs(conn);
                assert!(to_return.is_empty());
                assert_eq!(to_drop, vec![third.clone()]);

                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .requeue_closed_processing_inputs(conn, to_drop, true);
                game.run_native_menu_events(lp);
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .items
                        .iter()
                        .any(|(_, d)| d.stack.item == third.item && d.stack.count == third.count)
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn run_native_menu_events_defers_unloaded_dimension_drops_without_livelock() {
        use crate::game::server_side::levels::LevelId;
        use sunrise_gameplay_common::game::Dim;
        use sunrise_sim::lan::menu::NativeMenuEvent;

        with_toss_listened_guests(|game| {
            game.with_turn(|game, lp| {
                assert!(LevelId::loaded(lp, game, Dim::Nether).is_none());
                let (conn0, key0, conn1) = {
                    let host = game.server.lan.as_mut().unwrap();
                    let conn0 = host.hub.guests[0].conn;
                    let key0 = host.hub.guests[0].player;
                    let conn1 = host.hub.guests[1].conn;
                    host.hub
                        .update_guest(conn0, |g| {
                            g.dimension = "minecraft:the_nether".to_owned();
                        })
                        .unwrap();
                    (conn0, key0, conn1)
                };
                for slot in game
                    .server
                    .players
                    .parts(key0)
                    .unwrap()
                    .items
                    .inventory
                    .iter_mut()
                {
                    *slot = Some(ItemStack::new("minecraft:cobblestone", 64));
                }

                let diamond = ItemStack::new("minecraft:diamond", 1);
                let emerald = ItemStack::new("minecraft:emerald", 2);
                let gold = ItemStack::new("minecraft:gold_ingot", 3);
                {
                    let hub = &mut game.server.lan.as_mut().unwrap().hub;
                    hub.requeue_closed_processing_inputs(conn0, vec![diamond.clone()], true);
                    hub.native_menu_events.push(NativeMenuEvent::ReturnCarried {
                        conn: conn0,
                        item: emerald.clone(),
                    });
                    hub.requeue_closed_processing_inputs(conn1, vec![gold.clone()], true);
                }

                game.run_native_menu_events(lp);
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .items
                        .iter()
                        .any(|(_, d)| d.stack == gold)
                );
                assert!(
                    !lp.common
                        .lv
                        .bodies
                        .items
                        .iter()
                        .any(|(_, d)| d.stack == diamond || d.stack == emerald)
                );
                assert_eq!(
                    game.server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .native_menu_events
                        .as_slice(),
                    &[NativeMenuEvent::ReturnProcessingInputs {
                        conn: conn0,
                        items: vec![diamond.clone(), emerald.clone()],
                        drop_instead: true,
                    }]
                );

                let iron = ItemStack::new("minecraft:iron_ingot", 4);
                let coal = ItemStack::new("minecraft:coal", 5);
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .requeue_closed_processing_inputs(conn1, vec![iron, coal.clone()], true);
                failpoint::arm(At::ItemToss, "item_toss unwind during native_menu_events");
                let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    game.run_native_menu_events(lp);
                }));
                assert!(unwound.is_err());
                assert!(!failpoint::armed());
                assert_eq!(
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .take_closed_processing_inputs(conn1),
                    (Vec::new(), vec![coal])
                );
                assert_eq!(
                    game.server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .native_menu_events
                        .as_slice(),
                    &[NativeMenuEvent::ReturnProcessingInputs {
                        conn: conn0,
                        items: vec![diamond.clone(), emerald.clone()],
                        drop_instead: true,
                    }]
                );

                game.set_root_dim(lp, Dim::Nether).unwrap();
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                let nether = LevelId::loaded(lp, game, Dim::Nether).expect("nether loaded");
                game.run_native_menu_events(lp);
                assert!(
                    game.server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .native_menu_events
                        .is_empty()
                );
                game.run_in_level(lp, nether, |_g, lp| {
                    assert!(
                        lp.common
                            .lv
                            .bodies
                            .items
                            .iter()
                            .any(|(_, d)| d.stack == diamond)
                    );
                    assert!(
                        lp.common
                            .lv
                            .bodies
                            .items
                            .iter()
                            .any(|(_, d)| d.stack == emerald)
                    );
                })
                .unwrap();
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn station_and_merchant_removal_retain_unattempted_stacks_on_drop_unwind() {
        use sunrise_gameplay_common::game::{
            stations_common::{Kind as StationKind, Station},
            trading_common::MerchantState,
        };
        use sunrise_sim::merchant::Session;

        const PANIC: &str = "item_toss unwind during station or merchant removal";

        with_toss_listened_guests(|game| {
            game.with_turn(|game, lp| {
                let (conn, key) = {
                    let host = game.server.lan.as_ref().unwrap();
                    (host.hub.guests[0].conn, host.hub.guests[0].player)
                };

                // Anvil death removal drops two inputs; unwinding on slot 0 retains slot 1.
                let anvil_a = ItemStack::new("minecraft:iron_sword", 1);
                let anvil_b = ItemStack::new("minecraft:iron_ingot", 2);
                assert!(game.lan_open_station(
                    lp,
                    conn,
                    &Station::new(StationKind::Anvil, [1, 64, 1]),
                ));
                {
                    let gs = game
                        .guest_menus_mut(lp, conn)
                        .and_then(|p| p.station.as_mut())
                        .unwrap();
                    gs.menu.load_slot(0, Some(anvil_a));
                    gs.menu.load_slot(1, Some(anvil_b.clone()));
                }
                failpoint::arm(At::ItemToss, PANIC);
                let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    game.guest_remove_menus(lp, conn, MenuRemoval::Killed, false);
                }));
                assert!(unwound.is_err());
                assert!(!failpoint::armed());
                assert_eq!(
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .take_closed_processing_inputs(conn),
                    (Vec::new(), vec![anvil_b])
                );

                // Beacon live close returns carried before dropping payment; cursor unwind retains payment.
                let cursor = ItemStack::new("minecraft:emerald", 1);
                let payment = ItemStack::new("minecraft:diamond", 1);
                assert!(game.lan_open_station(
                    lp,
                    conn,
                    &Station::new(StationKind::Beacon, [1, 64, 1]),
                ));
                {
                    let gs = game
                        .guest_menus_mut(lp, conn)
                        .and_then(|p| p.station.as_mut())
                        .unwrap();
                    gs.menu.load_slot(0, Some(payment.clone()));
                }
                {
                    let parts = game.server.players.parts(key).unwrap();
                    for slot in parts.items.inventory.iter_mut() {
                        *slot = Some(ItemStack::new("minecraft:cobblestone", 64));
                    }
                    *parts.items.carried = Some(cursor.clone());
                }
                failpoint::arm(At::ItemToss, PANIC);
                let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    game.guest_remove_menus(lp, conn, MenuRemoval::Live, false);
                }));
                assert!(unwound.is_err());
                assert!(!failpoint::armed());
                assert_eq!(
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .take_closed_processing_inputs(conn),
                    (Vec::new(), vec![payment])
                );

                // Merchant non-Live removal retains both payments if carried overflow unwinds.
                let pay_a = ItemStack::new("minecraft:emerald", 3);
                let pay_b = ItemStack::new("minecraft:book", 1);
                game.lan_open_merchant(
                    lp,
                    conn,
                    MerchantState {
                        session: Box::new(Session::new(Vec::new(), false)),
                        scroll: 0,
                        dragging: false,
                        focused: None,
                        mob: None,
                        name: None,
                    },
                );
                {
                    let gm = game
                        .guest_menus_mut(lp, conn)
                        .and_then(|p| p.merchant.as_mut())
                        .unwrap();
                    gm.slots[0] = Some(pay_a.clone());
                    gm.slots[1] = Some(pay_b.clone());
                }
                *game.server.players.parts(key).unwrap().items.carried = Some(cursor);
                failpoint::arm(At::ItemToss, PANIC);
                let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    game.guest_remove_menus(lp, conn, MenuRemoval::ChangedDimension, false);
                }));
                assert!(unwound.is_err());
                assert!(!failpoint::armed());
                assert_eq!(
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .take_closed_processing_inputs(conn),
                    (Vec::new(), vec![pay_a.clone(), pay_b.clone()])
                );

                // Merchant drop settlement retains slot 1 if slot 0 unwinds.
                game.lan_open_merchant(
                    lp,
                    conn,
                    MerchantState {
                        session: Box::new(Session::new(Vec::new(), false)),
                        scroll: 0,
                        dragging: false,
                        focused: None,
                        mob: None,
                        name: None,
                    },
                );
                {
                    let gm = game
                        .guest_menus_mut(lp, conn)
                        .and_then(|p| p.merchant.as_mut())
                        .unwrap();
                    gm.slots[0] = Some(pay_a);
                    gm.slots[1] = Some(pay_b.clone());
                }
                failpoint::arm(At::ItemToss, PANIC);
                let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    game.guest_remove_menus(lp, conn, MenuRemoval::Killed, false);
                }));
                assert!(unwound.is_err());
                assert!(!failpoint::armed());
                assert_eq!(
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .take_closed_processing_inputs(conn),
                    (Vec::new(), vec![pay_b])
                );
            });
        });
    }
}
