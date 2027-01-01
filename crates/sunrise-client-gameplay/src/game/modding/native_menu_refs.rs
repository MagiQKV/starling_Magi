//! Handles to supported menus: client reads and clicks.
use crate::game::ClientGame;
use mod_api::__private::game::*;
use mod_api::{DragKind, LevelReadError, MenuClick, MenuRef, MouseButton, PlayerRef, SwapWith};
use sunrise_gameplay_common::game::transactions::{After, TransactionsGameExt as _};
use sunrise_items::items::ItemStack;
use sunrise_protocol::packets::play::{ContainerClose, Serverbound};
use sunrise_sim::menu::Input;

impl ClientGame<'_> {
    /// Submit clicks on the local player's live menu through normal prediction
    /// and `ContainerClick`. Slots use the same menu order as `slot`; `None`
    /// is outside (-999). All clicks are validated before any prediction or send.
    /// A drag expands to one complete quick-craft gesture.
    /// Refuses stale menus, invalid slots/hotbar indices, spectators, non-client hosts,
    /// the creative inventory screen and empty batches without changing items.
    /// True means submitted, not accepted by the server: its corrections win.
    pub fn menu_click(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        menu: MenuRef,
        clicks: &[MenuClick],
    ) -> bool {
        if self.common.is_logical_server()
            || self.client.screen == super::Screen::Creative
            || self.common.spectator(&lp.common)
        {
            return false;
        }
        let Some(name) = self.native_client_menu_name(menu) else {
            return false;
        };
        let Some(ops) = client_click_ops(name, clicks, self.instabuild(lp)) else {
            return false;
        };
        self.remote_menu_ops(lp, &ops)
    }

    /// Clear the creative screen's local cursor without sending a packet.
    pub(in crate::game) fn menu_destroy_carried(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        menu: MenuRef,
    ) -> Result<bool, mod_api::CarriedDestroyError> {
        use mod_api::CarriedDestroyError;
        if self.common.is_logical_server()
            || lp.common.pl.player.is_none()
            || self.common.res.rest.get().is_none()
            || !self.client.remote.as_ref().is_some_and(|r| r.logged_in)
        {
            return Err(CarriedDestroyError::Unavailable);
        }
        if self.native_client_menu_name(menu).is_none() {
            return Err(CarriedDestroyError::Stale);
        }
        if !lp.common.pl.creative {
            return Err(CarriedDestroyError::NotCreative);
        }
        // The visible screen can outlive a change to the active menu.
        if self.client.screen != super::Screen::Creative || self.remote_menu_type().is_some() {
            return Err(CarriedDestroyError::ServerOwnedMenu);
        }
        Ok(lp.common.pl.carried.take().is_some())
    }

    /// Close the local player's open container screen as Escape does
    /// (`AbstractContainerScreen.onClose`, `LocalPlayer.closeContainer`): the
    /// server is told (`ContainerClose`) and the screen goes. Refuses stale
    /// menus, non-client hosts and a menu whose screen is not open, such as
    /// the inventory menu while playing.
    pub(in crate::game) fn menu_close(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        menu: MenuRef,
    ) -> bool {
        if self.common.is_logical_server()
            || self.client.screen != super::Screen::Inventory
            || self.native_client_menu_name(menu).is_none()
        {
            return false;
        }
        if !self.has_open_transaction() {
            self.close_container_client(lp);
            self.set_screen(lp, super::Screen::Playing);
            self.capture(lp, true);
            return true;
        }

        // The validated handle carries the player/level identity, window (including
        // the player's inventory at window 0), and generation of this opening.
        let packet = Serverbound::ContainerClose(ContainerClose {
            container: menu.fields().window,
        });
        let canceled = self.client_packet_send_canceled(lp, &packet);
        let prepared = self
            .client
            .remote
            .as_ref()
            .filter(|remote| !canceled && remote.joined && remote.reconfiguring.is_none())
            .and_then(|remote| {
                let (_, generation) = remote.session.hold_incarnation()?;
                remote.session.prepare_held_play(packet, generation).ok()
            });
        self.after_commit(lp, After::ClientMenuClose { menu, prepared });
        true
    }

    /// Press button `button` of the local player's open menu as a click on
    /// one of its buttons does (`MultiPlayerGameMode.handleInventoryButtonClick`,
    /// `ContainerButtonClick`): the server's menu decides what it does
    /// (`clickMenuButton`, and `menu_button` for a mod's menu). For a client
    /// mod's own input on a menu's screen other than a press, such as a key
    /// or the wheel; no sound, that is the screen's. Refuses
    /// stale menus, non-client hosts and the inventory menu, which no server
    /// opened. True means sent, not that the menu took it.
    pub(in crate::game) fn menu_click_button(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        menu: MenuRef,
        button: i32,
    ) -> bool {
        !self.common.is_logical_server()
            && self.native_client_menu_name(menu).is_some()
            && self.remote_button_click(lp, button)
    }

    /// Number of slots currently accepted into the local player's open container or creative
    /// screen's active quick-craft drag (`AbstractContainerScreen.isQuickCrafting` /
    /// `quickCraftSlots.size()`). `None` when no quick-craft drag is active or unavailable.
    pub(in crate::game) fn menu_quick_craft_slot_count(
        &self,
        lp: &crate::game::ClientTurn,
        menu: MenuRef,
    ) -> Option<usize> {
        if self.common.is_logical_server()
            || !matches!(
                self.client.screen,
                super::Screen::Inventory | super::Screen::Creative
            )
            || !self.screen_hooks_open(lp)
            || self.native_client_menu_name(menu).is_none()
        {
            return None;
        }
        self.client.inv_drag.as_ref().map(|(_, slots)| slots.len())
    }

    /// Abandon the open container or creative screen's active quick-craft gesture without moving
    /// items or sending a click, leaving the physical release to normal cleanup without
    /// committing the drag or picking up another slot.
    pub(in crate::game) fn menu_cancel_quick_craft(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        menu: MenuRef,
    ) -> bool {
        if self.common.is_logical_server()
            || !matches!(
                self.client.screen,
                super::Screen::Inventory | super::Screen::Creative
            )
            || !self.screen_hooks_open(lp)
            || self.native_client_menu_name(menu).is_none()
        {
            return false;
        }
        if self.client.inv_drag.take().is_some() {
            self.client.inv_clicks.skip_release();
            true
        } else {
            false
        }
    }

    pub(in crate::game) fn menu_slot_boxes(
        &self,
        lp: &crate::game::ClientTurn,
        menu: MenuRef,
    ) -> Option<Vec<Option<[f32; 4]>>> {
        if !matches!(
            self.client.screen,
            super::Screen::Inventory | super::Screen::Creative
        ) || !self.screen_hooks_open(lp)
        {
            return None;
        }
        let name = self.native_client_menu_name(menu)?;
        // The framebuffer `Renderer::render` leaves behind while it has the renderer out, so a
        // frame callback reads the boxes too.
        let framebuffer = self.renderer_framebuffer()?;
        let frame = self.gui_frame_for(framebuffer);
        self.inventory_menu_slot_boxes_in(lp, menu.fields().window, name, frame.size())
    }

    pub(in crate::game) fn menu_creative_catalog(
        &self,
        lp: &crate::game::ClientTurn,
        menu: MenuRef,
    ) -> Option<Vec<([f32; 4], Option<ItemStack>)>> {
        use sunrise_client::creative::Creative;
        if self.client.screen != super::Screen::Creative || !self.screen_hooks_open(lp) {
            return None;
        }
        self.native_client_menu_name(menu)?;
        let framebuffer = self.renderer_framebuffer()?;
        if !self.creative_tab_open() {
            return Some(Vec::new());
        }
        let frame = self.gui_frame_for(framebuffer);
        let (ox, oy) = Self::creative_origin_in(frame.size());
        let shown = self
            .client
            .creative_screen
            .0
            .display_window(&self.common.pack.names);
        Some(
            Creative::display_slots()
                .map(|(slot, (x, y))| ([ox + x, oy + y, 16.0, 16.0], shown.stack(slot).cloned()))
                .collect(),
        )
    }

    #[allow(dead_code)]
    pub(in crate::game::client_side) fn inventory_menu_slot_boxes(
        &self,
        lp: &crate::game::ClientTurn,
        window: i32,
        name: &str,
        batch: &super::HudBatch,
    ) -> Option<Vec<Option<[f32; 4]>>> {
        self.inventory_menu_slot_boxes_in(lp, window, name, batch.size())
    }

    #[inline(always)]
    pub(in crate::game::client_side) fn inventory_menu_slot_boxes_in(
        &self,
        lp: &crate::game::ClientTurn,
        window: i32,
        name: &str,
        gui: (f32, f32),
    ) -> Option<Vec<Option<[f32; 4]>>> {
        if self.book_covers_menu(lp, gui.0) {
            return None;
        }
        let kind = self.native_screen_menu_type(window, name);
        let slot_id = |slot| {
            sunrise_gameplay_common::game::inventory_screen_slot_with_type(name, slot, || kind)
        };
        match kind {
            None => {
                slot_id(0)?;
            }
            Some(kind) if kind.slot_count() == 0 => return Some(Vec::new()),
            Some(_) => {}
        }
        let visible = self.slots(lp);
        let (ox, oy) = self.inventory_origin_in(lp, gui);
        Some(
            (0..)
                .map_while(slot_id)
                .map(|slot| {
                    visible.contains(&slot).then(|| {
                        let (x, y) = self.slot_position(lp, slot);
                        [ox + x, oy + y, 16.0, 16.0]
                    })
                })
                .collect(),
        )
    }

    pub(in crate::game) fn menu_merchant_offers<'a>(
        &self,
        lp: &'a crate::game::ClientTurn,
        menu: MenuRef,
    ) -> Result<Option<&'a [sunrise_sim::merchant::MerchantOffer]>, LevelReadError> {
        if self.native_client_menu_name(menu) != Some("minecraft:merchant") {
            return Ok(None);
        }
        let merchant = lp
            .common
            .pl
            .station
            .as_ref()
            .and_then(|station| station.merchant.as_ref())
            .ok_or(LevelReadError::Unavailable)?;
        Ok(Some(&merchant.session.offers))
    }

    /// Selected offer index (`MerchantScreen.shopItem`) while it still names a synchronized offer.
    pub(in crate::game) fn menu_selected_trade(
        &self,
        lp: &crate::game::ClientTurn,
        menu: MenuRef,
    ) -> Option<usize> {
        if self.native_client_menu_name(menu) != Some("minecraft:merchant") {
            return None;
        }
        let session = &lp
            .common
            .pl
            .station
            .as_ref()
            .and_then(|station| station.merchant.as_ref())?
            .session;
        (session.selection_hint < session.offers.len()).then_some(session.selection_hint)
    }

    /// Select an offer on the open merchant menu via the same prediction and `SelectTrade` send path.
    pub(in crate::game) fn menu_select_trade(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        menu: MenuRef,
        index: usize,
    ) -> bool {
        if self.common.is_logical_server()
            || self.native_client_menu_name(menu) != Some("minecraft:merchant")
            || lp
                .common
                .pl
                .station
                .as_ref()
                .and_then(|station| station.merchant.as_ref())
                .is_none_or(|merchant| index >= merchant.session.offers.len())
        {
            return false;
        }
        self.try_move_items(lp, index);
        true
    }

    pub(in crate::game) fn native_client_menu_name(&self, menu: MenuRef) -> Option<&str> {
        let remote = self
            .client
            .remote
            .as_ref()
            .filter(|remote| remote.logged_in)?;
        let player = self.client_local_player()?;
        (menu.fields().player == player
            && menu.fields().generation == remote.menu.generation
            && menu.fields().window == remote.menu.as_ref().map_or(0, |entry| entry.0))
        .then_some(())?;
        Some(
            remote
                .menu
                .as_ref()
                .map_or("inventory", |entry| entry.1.as_str()),
        )
    }

    pub(in crate::game) fn client_player_container_menu(
        &self,
        lp: &crate::game::ClientTurn,
        player: PlayerRef,
    ) -> Option<MenuRef> {
        self.player_read_both(lp, player)?;
        let remote = self.client.remote.as_ref()?;
        let (window, name) = remote
            .menu
            .as_ref()
            .map_or((0, "inventory"), |entry| (entry.0, entry.1.as_str()));
        if self.native_screen_menu_type(window, name).is_none() {
            sunrise_gameplay_common::game::inventory_screen_slot_with_type(name, 0, || None)?;
        }
        Some(mod_api::__private::game::menu_ref(
            player,
            window,
            remote.menu.generation,
        ))
    }

    pub(in crate::game) fn menu_opening(&self, menu: MenuRef) -> Option<mod_api::MenuOpening> {
        self.native_client_menu_name(menu)?;
        let remote = self.client.remote.as_ref()?;
        let window = menu.fields().window;
        if window == 0
            || remote.registries.menu_extra_revision
                < sunrise_protocol::menu_extra::OPENING_REVISION
        {
            return None;
        }
        Some(mod_api::__private::game::menu_opening(
            window,
            remote.menu.opening?,
        ))
    }

    pub(in crate::game) fn client_menu_kind(&self, menu: MenuRef) -> Option<Option<String>> {
        let name = self.native_client_menu_name(menu)?;
        Some(
            (name != "inventory"
                && !name.starts_with(sunrise_gameplay_common::game::remote::MOUNT_MENU))
            .then(|| name.to_owned()),
        )
    }

    pub(in crate::game) fn client_menu_slot_count(&self, menu: MenuRef) -> Option<usize> {
        let name = self.native_client_menu_name(menu)?;
        if let Some(kind) = self.native_screen_menu_type(menu.fields().window, name) {
            return Some(kind.slot_count());
        }
        let count = (0..)
            .map_while(|slot| {
                sunrise_gameplay_common::game::inventory_screen_slot_with_type(name, slot, || None)
            })
            .count();
        (count != 0).then_some(count)
    }

    pub(in crate::game) fn client_menu_state_id(&self, menu: MenuRef) -> Option<i32> {
        let remote = self.client.remote.as_ref()?;
        self.native_client_menu_name(menu)?;
        Some(remote.state_id)
    }

    pub(in crate::game) fn client_menu_carried(
        &self,
        lp: &crate::game::ClientTurn,
        menu: MenuRef,
    ) -> Option<Option<ItemStack>> {
        self.native_client_menu_name(menu)?;
        Some(lp.common.pl.carried.clone())
    }

    pub(in crate::game) fn client_menu_slot(
        &self,
        lp: &crate::game::ClientTurn,
        menu: MenuRef,
        slot: usize,
    ) -> Option<Option<ItemStack>> {
        let index = self.client_menu_game_slot(menu, slot)?;
        Some(self.slot_view(lp, index))
    }

    /// `Slot.mayPlace`, then `Slot.getMaxStackSize`, of the local player's open menu as this
    /// client's click prediction asks them: the menu is built as a click builds it, with the
    /// mods' `menu_slot_rules` and `can_equip` Parts lent. None for a stale or foreign menu, an
    /// index outside it, or a menu the client's prediction does not model.
    pub(in crate::game) fn menu_slot_holds(
        &self,
        lp: &crate::game::ClientTurn,
        menu: MenuRef,
        slot: usize,
        stack: &ItemStack,
    ) -> Option<u32> {
        self.with_client_menu_slot(lp, menu, slot, |built, env| {
            built.slot_holds(env, slot, stack)
        })
    }

    /// `Slot.mayPickup` of the local player's open menu as this client's click prediction asks
    /// it, with the stack the slot holds. None as for [`Self::menu_slot_holds`].
    pub(in crate::game) fn menu_slot_gives(
        &self,
        lp: &crate::game::ClientTurn,
        menu: MenuRef,
        slot: usize,
    ) -> Option<bool> {
        self.with_client_menu_slot(lp, menu, slot, |built, env| built.slot_gives(env, slot))
    }

    /// Ask the local player's live menu, built as a click builds it, about menu index `slot`.
    /// The built menu numbers its slots as vanilla's menu does (the indices `ContainerClick`
    /// carries), so `slot` is asked as it is, the crafter's inert result slot included. None
    /// when the built menu is not the one `menu` names (another registry menu type: a window the
    /// client's prediction does not model) or has no such slot.
    fn with_client_menu_slot<R>(
        &self,
        lp: &crate::game::ClientTurn,
        menu: MenuRef,
        slot: usize,
        ask: impl FnOnce(&sunrise_sim::menu::Menu, &sunrise_sim::menu::Env) -> R,
    ) -> Option<R> {
        use sunrise_gameplay_common::game::{native_menu_ids, remote};
        let name = self.native_client_menu_name(menu)?;
        self.with_client_menu(lp, false, |built, env| {
            let built = &built.menu;
            let models = match name {
                "inventory" => built.registry_id() == Some(sunrise_sim::menu::INVENTORY_MENU),
                mount if mount.starts_with(remote::MOUNT_MENU) => {
                    built.registry_id() == Some(native_menu_ids::MOUNT_MENU)
                }
                other => built.registry_id() == Some(other),
            };
            (models && slot < built.slot_count()).then(|| ask(built, env))
        })?
    }

    /// The game slot that menu index `slot` of the local player's live menu shows.
    fn client_menu_game_slot(&self, menu: MenuRef, slot: usize) -> Option<usize> {
        let name = self.native_client_menu_name(menu)?;
        sunrise_gameplay_common::game::inventory_screen_slot(name, i32::try_from(slot).ok()?)
    }
}
pub(in crate::game) fn client_click_ops(
    menu: &str,
    clicks: &[MenuClick],
    creative: bool,
) -> Option<Vec<(Option<usize>, i32, Input)>> {
    if clicks.is_empty() {
        return None;
    }
    let mapped_slot = |slot| {
        sunrise_gameplay_common::game::inventory_screen_slot(
            menu,
            i32::from(i16::try_from(slot).ok()?),
        )
    };
    let mut ops = Vec::new();
    for click in clicks {
        let op = match click {
            MenuClick::Pickup { slot, button } => (
                match slot {
                    Some(slot) => Some(mapped_slot(*slot)?),
                    None => None,
                },
                match button {
                    MouseButton::Left => 0,
                    MouseButton::Right => 1,
                },
                Input::Pickup,
            ),
            MenuClick::QuickMove { slot } => (Some(mapped_slot(*slot)?), 0, Input::QuickMove),
            MenuClick::Swap { slot, with } => (
                Some(mapped_slot(*slot)?),
                match with {
                    SwapWith::Hotbar(index) if *index <= 8 => i32::from(*index),
                    SwapWith::Offhand => 40,
                    _ => return None,
                },
                Input::Swap,
            ),
            MenuClick::Clone { slot } if creative => (Some(mapped_slot(*slot)?), 2, Input::Clone),
            MenuClick::Throw { slot, whole_stack } => (
                Some(mapped_slot(*slot)?),
                i32::from(*whole_stack),
                Input::Throw,
            ),
            MenuClick::Drag { kind, slots } => {
                let mode = match kind {
                    DragKind::Split => 0,
                    DragKind::One => 4,
                    DragKind::Clone if creative => 8,
                    _ => return None,
                };
                ops.push((None, mode, Input::QuickCraft));
                for slot in slots {
                    ops.push((Some(mapped_slot(*slot)?), mode + 1, Input::QuickCraft));
                }
                ops.push((None, mode + 2, Input::QuickCraft));
                continue;
            }
            MenuClick::PickupAll { slot } => (Some(mapped_slot(*slot)?), 0, Input::PickupAll),
            _ => return None,
        };
        ops.push(op);
    }
    Some(ops)
}

#[cfg(any(test, feature = "test-support"))]
pub mod tests {

    #[cfg(any(test, feature = "test-support"))]
    use super::*;
    #[cfg(any(test, feature = "test-support"))]
    use std::sync::Mutex;
    use std::sync::{
        Arc,
        atomic::{AtomicI32, AtomicUsize},
    };
    use sunrise_gameplay_common::game::SideGame as _;
    use sunrise_gameplay_common::game::native_menu_refs_common::NativeMenuRefsCommonGameExt1 as _;
    use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
    use sunrise_protocol::packets::configuration::ClientInformation;
    use sunrise_sim::lan::{Joined, PlayerSender, guest::Guest};

    #[cfg(any(test, feature = "test-support"))]
    pub(in crate::game) const PANEL: &str = "test:panel";

    #[cfg(any(test, feature = "test-support"))]
    pub struct Panel {
        pub(in crate::game) opening: Arc<Mutex<Option<(MenuRef, usize)>>>,
    }
    #[cfg(any(test, feature = "test-support"))]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Panel {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            r.register_menu_screen(
                PANEL,
                Arc::new(
                    |_: &dyn mod_api::ClientHost, open: mod_api::MenuScreenOpen<'_>| {
                        Some(mod_api::MenuScreen::new(mod_api::MenuScreenLayout {
                            width: 176.0,
                            height: 166.0,
                            slots: (0..open.backing_slots)
                                .map(|index| {
                                    Some(mod_api::ScreenSlot {
                                        position: [
                                            8.0 + (index % 9) as f32 * 18.0,
                                            18.0 + (index / 9) as f32 * 18.0,
                                        ],
                                        no_item_icon: None,
                                    })
                                })
                                .collect(),
                            ..Default::default()
                        }))
                    },
                ),
            )
            .unwrap();
        }

        fn screen_opening(
            &self,
            host: &dyn mod_api::ClientHost,
            event: &mut mod_api::ScreenOpeningEvent<'_>,
        ) -> Option<mod_api::ScreenOpening> {
            if event.current.id == "playing" && event.new.menu == Some(PANEL) {
                let menu = host.local_player()?.container_menu(host)?;
                let count = menu.slot_count(host)?;
                *self.opening.lock().unwrap() = Some((menu, count));
            }
            None
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_panel(
        slots: usize,
        test: impl FnOnce(&mut crate::game::ClientGame<'_>, &Mutex<Option<(MenuRef, usize)>>),
    ) {
        with_panel_fixture(slots, |opening| {
            super::super::native_entity_refs::tests::with_client_game(|game| {
                let _server = game.with_here(|game, lp| {
                    crate::game::client_side::native_client_session::tests::logged_client(game, lp)
                });
                install_panel_registry(game);
                test(game, opening);
            });
        });
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_panel_here(
        slots: usize,
        test: impl FnOnce(
            &mut crate::game::ClientGame<'_>,
            &mut crate::game::ClientTurn,
            &Mutex<Option<(MenuRef, usize)>>,
        ),
    ) {
        with_panel(slots, |game, opening| {
            game.with_here(|game, lp| test(game, lp, opening))
        });
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_panel_fixture(slots: usize, test: impl FnOnce(&Mutex<Option<(MenuRef, usize)>>)) {
        let opening = Arc::new(Mutex::new(None));
        let panel = Panel {
            opening: opening.clone(),
        };
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new("test", Box::new(panel))].into();
        mod_api::testing::engine_platform::with_mods(mods.clone(), || {
            mod_api::testing::engine_platform::install_parts_fixture(&mods).unwrap();
            sunrise_level::containers::with_mod_menu_types(
                [(
                    PANEL.into(),
                    "test".into(),
                    slots,
                    0,
                    vec![],
                    vec![],
                    None,
                    None,
                    false,
                    None,
                )],
                || test(&opening),
            );
        });
    }

    #[cfg(any(test, feature = "test-support"))]
    fn install_panel_registry(game: &mut crate::game::ClientGame<'_>) {
        Arc::make_mut(&mut game.client.remote.as_mut().unwrap().builtin)
            .registries
            .insert(
                "minecraft:menu".into(),
                sunrise_protocol::registry::Ids::from_names(vec![PANEL.into()]),
            );
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(in crate::game::client_side) fn open_panel(
        game: &mut crate::game::ClientGame<'_>,
        lp: &mut crate::game::ClientTurn,
    ) {
        use sunrise_protocol::packets::play::{Clientbound, OpenScreen};
        game.handle_packet(
            lp,
            Clientbound::OpenScreen(OpenScreen {
                container: 1,
                menu: 0,
                title: sunrise_core::nbt::Tag::String("Panel".into()),
            }),
        )
        .unwrap();
        assert!(game.native_screen_shown(lp));
    }

    /// A frame callback reads the open inventory's slot boxes while `Renderer::render` has the
    /// renderer out, from the framebuffer it left behind (#5864).
    #[test]
    #[ignore = "daily"]
    fn slot_boxes_are_read_during_a_frame() {
        with_panel_here(0, |game, lp, _| {
            // In the world, past the level load: the inventory is a screen hooks see.
            game.client.remote.as_mut().unwrap().level_load.finish();
            game.client.title.0 = None;
            lp.common
                .pl
                .player
                .set_live(sunrise_sim::motion::PlayerMotion::new(
                    game.motion,
                    sunrise_core::geometry::Vec3::new(0.5, 64.0, 0.5),
                ));
            game.client.screen = super::super::Screen::Inventory;
            let menu = game
                .player_container_menu(lp, game.local_player().unwrap())
                .unwrap();
            assert!(game.client.renderer.0.is_none());
            assert_eq!(game.menu_slot_boxes(lp, menu), None, "no window, no boxes");
            game.client
                .render_snapshot
                .set(Some(super::super::RenderSnapshot {
                    gui_frame: None,
                    framebuffer: [800, 600],
                    prepared_generation: None,
                    staged_prepared_draws: 0,
                }));
            let batch =
                super::super::HudBatch::new([800, 600], game.client.settings.gui_scale_inputs());
            assert!(
                game.screen_hooks_open(lp),
                "the open screen counts during a frame"
            );
            assert_eq!(game.native_client_menu_name(menu), Some("inventory"));
            assert!(
                game.inventory_menu_slot_boxes(lp, 0, "inventory", &batch)
                    .is_some()
            );
            let boxes = game.menu_slot_boxes(lp, menu).unwrap();
            assert_eq!(boxes.len(), 46);
            assert_eq!(
                Some(boxes),
                game.inventory_menu_slot_boxes(lp, 0, "inventory", &batch)
            );
        });
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn check_inventory_boxes_follow_menu_indices_and_the_input_layout(
        game: &mut crate::game::ClientGame<'_>,
        opening: &Mutex<Option<(MenuRef, usize)>>,
    ) {
        use sunrise_gameplay_common::game::SideAt;

        game.with_here(|game, lp| {
            game.client.screen = super::super::Screen::Inventory;
            let batch =
                super::super::HudBatch::new([800, 600], game.client.settings.gui_scale_inputs());
            let boxes = game
                .inventory_menu_slot_boxes(lp, 0, "inventory", &batch)
                .unwrap();
            assert_eq!(boxes.len(), 46);
            for (index, expected_slot) in [(0, 200), (9, 9), (36, 0), (45, 504)] {
                let [x, y, w, h] = boxes[index].unwrap();
                assert_eq!(
                    game.slot_at(lp, &batch, x + w / 2.0, y + h / 2.0),
                    Some(expected_slot)
                );
            }
            assert!(
                game.inventory_menu_slot_boxes(lp, 1, PANEL, &batch)
                    .is_none()
            );
            game.client.screen = super::super::Screen::Playing;
            open_panel(game, lp);
            let menu = game
                .player_container_menu(lp, game.local_player().unwrap())
                .unwrap();
            assert_eq!(
                *opening.lock().unwrap(),
                Some((menu, 0)),
                "the same live handle and count are available during screen_opening"
            );
            assert!(
                game.inventory_menu_slot_boxes(lp, 1, "unsupported", &batch)
                    .is_none()
            );
            assert_eq!(
                game.inventory_menu_slot_boxes(lp, 1, PANEL, &batch),
                Some(vec![])
            );
            assert!(
                SideAt::as_server_host_mut(&mut game.at(lp)).is_none(),
                "the client cannot write the live menu's data slots"
            );
        });
    }

    #[cfg(test)]
    pub(in crate::game::client_side) fn creative_tab(
        game: &mut crate::game::ClientGame<'_>,
        pick: impl Fn(&sunrise_client::creative::Tab) -> bool,
    ) {
        let tab = game
            .client
            .creative_screen
            .0
            .tabs
            .iter()
            .position(pick)
            .unwrap();
        game.client.creative_screen.0.select(tab);
    }

    #[cfg(test)]
    /// A hidden window's offscreen renderer over a joined level with the player's body in it,
    /// so the public screen reads have a window to lay the screen out in. The event loop
    /// returned holds the window.
    pub(in crate::game::client_side) fn offscreen_window(
        game: &mut crate::game::ClientGame<'_>,
        lp: &mut crate::game::ClientTurn,
    ) -> winit::event_loop::EventLoop<()> {
        let (event_loop, window) = crate::game::native_entity_refs::tests::test_window([320, 240]);
        game.options.offscreen = true;
        {
            let renderer = game.new_renderer(window).unwrap();
            game.set_renderer(renderer);
        }
        let remote = game.client.remote.as_mut().unwrap();
        remote.level_load.finish();
        let mut body = sunrise_sim::motion::PlayerMotion::new(
            game.common.motion,
            sunrise_core::geometry::Vec3::ZERO,
        );
        body.entity_id = remote.entity_id;
        lp.common.pl.player.set_live(body);
        event_loop
    }

    #[cfg(test)]
    pub(in crate::game::client_side) fn window_batch(
        game: &crate::game::ClientGame<'_>,
    ) -> super::super::HudBatch {
        let config = &game.client.renderer.0.as_ref().unwrap().config;
        super::super::HudBatch::new(
            [config.width, config.height],
            game.client.settings.gui_scale_inputs(),
        )
    }

    #[cfg(test)]
    /// The creative screen's boxes, read through `MenuRef::slot_boxes`, are `InventoryMenu`'s
    /// 46 slots where `CreativeModeInventoryScreen.selectTab` puts them, and each box's centre
    /// hovers its slot.
    #[test]
    #[ignore = "daily"]
    fn creative_boxes_follow_the_selected_tab() {
        sunrise_gameplay_common::game::in_own_process(
            "game::client_side::native_menu_refs::tests::creative_boxes_follow_the_selected_tab",
            || {
                with_panel_here(0, |game, lp, _| {
                    let _window = offscreen_window(game, lp);
                    lp.common.pl.creative = true;
                    game.client.screen = super::super::Screen::Creative;
                    game.refresh_creative_tabs(lp);
                    let batch = window_batch(game);
                    let (ox, oy) = crate::game::ClientGame::creative_origin(&batch);
                    // Menu index, game slot, position on the inventory tab, shown on item tabs.
                    let expected = |index: usize| -> Option<(usize, (f32, f32), bool)> {
                        let row = |i: usize| (9.0 + (i % 9) as f32 * 18.0, (i / 9) as f32 * 18.0);
                        match index {
                            5..=8 => {
                                let i = index - 5;
                                let at =
                                    (54.0 + (i / 2) as f32 * 54.0, 6.0 + (i % 2) as f32 * 27.0);
                                Some((500 + i, at, false))
                            }
                            9..=35 => {
                                let (x, y) = row(index - 9);
                                Some((index, (x, 54.0 + y), false))
                            }
                            36..=44 => Some((index - 36, (row(index - 36).0, 112.0), true)),
                            45 => Some((504, (35.0, 20.0), false)),
                            _ => None,
                        }
                    };
                    for tab in ["inventory", "items", "search"] {
                        creative_tab(game, |t| match tab {
                            "inventory" => t.inventory,
                            "items" => !t.inventory && !t.search && !t.items.is_empty(),
                            _ => t.search,
                        });
                        let at = game.at_ref(lp);
                        let host: &dyn mod_api::ClientHost = &at;
                        let menu = host.local_player().unwrap().container_menu(host).unwrap();
                        let boxes = menu.slot_boxes(host).unwrap();
                        assert_eq!(boxes.len(), 46, "{tab}");
                        for (index, found) in boxes.into_iter().enumerate() {
                            let want = expected(index)
                                .filter(|&(_, _, item_tab)| tab == "inventory" || item_tab);
                            assert_eq!(
                                found,
                                want.map(|(_, (x, y), _)| [ox + x, oy + y, 16.0, 16.0]),
                                "{tab} slot {index}"
                            );
                            if let Some((slot, (x, y), _)) = want {
                                assert_eq!(
                                    game.slot_at(lp, &batch, ox + x + 8.0, oy + y + 8.0),
                                    Some(slot),
                                    "{tab} slot {index}"
                                );
                            }
                        }
                    }
                })
            },
        );
    }

    #[cfg(test)]
    /// `screen_hovered_stack` gives a mod the hovered slot's whole stack, components included,
    /// on the inventory screen and on both kinds of creative tab, where a catalog slot shows
    /// the scrolled list; nothing over an empty slot, the trash slot or the world.
    #[test]
    #[ignore = "daily"]
    fn the_hovered_stack_keeps_its_components() {
        sunrise_gameplay_common::game::in_own_process(
            "game::client_side::native_menu_refs::tests::the_hovered_stack_keeps_its_components",
            || {
                use mod_api::{Tag, prelude::ScreensClientHost};
                use sunrise_client::creative::Creative;
                use sunrise_core::nbt::JavaString;
                use sunrise_gameplay_common::game::{
                    api_values::TryIntoEngine as _, tables::GameItems as _,
                };

                fn component<'s>(stack: &'s mod_api::ItemStack, id: &str) -> Option<&'s Tag> {
                    stack.components()?.as_nbt().get(&JavaString::from(id))
                }
                let key = |id| mod_api::__private::item_key(id).unwrap();
                let is_sword = |stack: Option<mod_api::ItemStack>| {
                    let stack = stack.expect("the sword");
                    assert_eq!(stack.item(), key("minecraft:diamond_sword"));
                    assert_eq!(stack.count(), 1);
                    assert_eq!(stack.damage_component(), Some(5));
                    assert_eq!(
                        component(&stack, "minecraft:enchantments"),
                        Some(&Tag::compound([("minecraft:sharpness", Tag::Int(3))]))
                    );
                    assert_eq!(
                        component(&stack, "minecraft:custom_name"),
                        Some(&Tag::String("Blade".into()))
                    );
                };
                let is_potion = |stack: Option<mod_api::ItemStack>| {
                    let stack = stack.expect("the potion");
                    assert_eq!(stack.item(), key("minecraft:potion"));
                    assert_eq!(stack.count(), 1);
                    assert_eq!(
                        component(&stack, "minecraft:potion_contents"),
                        Some(&Tag::compound([(
                            "potion",
                            Tag::String("minecraft:strong_healing".into())
                        )]))
                    );
                };
                let is_stone = |stack: Option<mod_api::ItemStack>| {
                    let stack = stack.expect("the stone");
                    assert_eq!(stack.item(), key("minecraft:stone"));
                    assert_eq!(stack.count(), 17);
                    assert!(stack.components().is_none());
                };
                with_panel_here(0, |game, lp, _| {
                    let _window = offscreen_window(game, lp);
                    let batch = window_batch(game);
                    let hover = |game: &mut crate::game::ClientGame<'_>,
                                 lp: &mut crate::game::ClientTurn,
                                 slot: usize| {
                        let (ox, oy) = game.inventory_origin(lp, &batch);
                        let (x, y) = game.slot_position(lp, slot);
                        game.client.cursor = (ox + x + 8.0, oy + y + 8.0);
                        ScreensClientHost::screen_hovered_stack(&game.at_ref(lp))
                    };
                    let sword = game
                        .item_from_snbt(r#"{id:"minecraft:diamond_sword",count:1,components:{"minecraft:damage":5,"minecraft:enchantments":{"minecraft:sharpness":3},"minecraft:custom_name":"Blade"}}"#)
                        .unwrap()
                        .try_into_engine(game.items())
                        .unwrap();
                    let potion = game
                        .item_from_snbt(r#"{id:"minecraft:potion",count:1,components:{"minecraft:potion_contents":{potion:"minecraft:strong_healing"}}}"#)
                        .unwrap()
                        .try_into_engine(game.items())
                        .unwrap();
                    lp.common.pl.inventory[0] = Some(sword.clone());
                    lp.common.pl.inventory[9] = Some(potion.clone());
                    lp.common.pl.inventory[10] = Some(ItemStack::new("minecraft:stone", 17));
                    lp.common.pl.inventory[11] = None;
                    lp.common.pl.armor[0] = Some(sword.clone());

                    game.client.screen = super::super::Screen::Inventory;
                    is_potion(hover(game, lp, 9));
                    is_stone(hover(game, lp, 10));
                    assert_eq!(hover(game, lp, 11), None);
                    game.client.screen = super::super::Screen::Playing;
                    assert_eq!(hover(game, lp, 9), None);

                    lp.common.pl.creative = true;
                    game.client.screen = super::super::Screen::Creative;
                    game.refresh_creative_tabs(lp);
                    creative_tab(game, |t| t.inventory);
                    is_potion(hover(game, lp, 9));
                    is_sword(hover(game, lp, 500));
                    assert_eq!(hover(game, lp, 11), None);
                    let (ox, oy) = game.inventory_origin(lp, &batch);
                    let (tx, ty) = Creative::TRASH_POSITION;
                    game.client.cursor = (ox + tx + 8.0, oy + ty + 8.0);
                    assert_eq!(
                        ScreensClientHost::screen_hovered_stack(&game.at_ref(lp)),
                        None
                    );

                    // Seven rows: scrolled to the bottom, the first shown row is the third.
                    creative_tab(game, |t| !t.inventory && !t.search && !t.items.is_empty());
                    let tab = game.client.creative_screen.0.selected_index();
                    let mut items = vec![ItemStack::new("minecraft:stone", 17); 63];
                    items[0] = sword.clone();
                    items[1].count = 0;
                    items[18] = potion;
                    game.client.creative_screen.0.tabs[tab].items = items;
                    game.client.creative_screen.0.forget_items();
                    is_sword(hover(game, lp, Creative::DISPLAY));
                    assert_eq!(hover(game, lp, Creative::DISPLAY + 1), None);
                    is_stone(hover(game, lp, Creative::DISPLAY + 2));
                    is_sword(hover(game, lp, 0));
                    game.client.creative_screen.0.scroll = 1.0;
                    is_potion(hover(game, lp, Creative::DISPLAY));

                    search_only_stone(&mut game.client.creative_screen.0);
                    is_stone(hover(game, lp, Creative::DISPLAY));
                    is_sword(hover(game, lp, 0));
                });
            },
        );
    }

    #[cfg(test)]
    /// A new screen whose one tab, Search, holds 17 stone.
    fn search_only_stone(creative: &mut sunrise_client::creative::Creative) {
        use sunrise_items::creative_catalog::TabContents;

        *creative = sunrise_client::creative::Creative::from_json(&serde_json::json!({
            "schema": 4, "item_features": {}, "potion_features": {}, "tabs": [{
                "id": "minecraft:search", "type": "SEARCH", "title": "Search Items", "build": []
            }]
        }))
        .unwrap();
        let stone = ItemStack::new("minecraft:stone", 17);
        let search = TabContents {
            display: vec![stone.clone()],
            search: vec![stone],
        };
        creative.publish(
            vec![Arc::new(search)].into(),
            Default::default(),
            Default::default(),
            &Default::default(),
        );
    }

    #[cfg(test)]
    /// The creative catalog follows tab, scroll and cursor state through the client host.
    #[test]
    #[ignore = "daily"]
    fn creative_catalog_shows_the_scrolled_list() {
        sunrise_gameplay_common::game::in_own_process(
            "game::client_side::native_menu_refs::tests::creative_catalog_shows_the_scrolled_list",
            || {
                use mod_api::{Tag, prelude::ScreensClientHost};
                use sunrise_core::nbt::JavaString;
                use sunrise_gameplay_common::game::{
                    api_values::TryIntoEngine as _, tables::GameItems as _,
                };

                let key = |id| mod_api::__private::item_key(id).unwrap();
                let named = |stack: &mod_api::ItemStack| {
                    stack
                        .components()
                        .and_then(|c| c.as_nbt().get(&JavaString::from("minecraft:custom_name")))
                        .cloned()
                };
                with_panel_here(0, |game, lp, _| {
                    lp.common.pl.creative = true;
                    game.client.screen = super::super::Screen::Creative;
                    game.refresh_creative_tabs(lp);
                    creative_tab(game, |t| !t.inventory && !t.search && !t.items.is_empty());
                    let menu = game
                        .player_container_menu(lp, game.local_player().unwrap())
                        .unwrap();
                    let at = game.at_ref(lp);
                    let host: &dyn mod_api::ClientHost = &at;
                    assert_eq!(menu.creative_catalog(host), None, "no window");

                    let _window = offscreen_window(game, lp);
                    let batch = window_batch(game);
                    // A 320x240 window at GUI scale 1: leftPos (320 - 195) / 2, topPos (240 - 136) / 2.
                    assert_eq!((batch.width, batch.height), (320.0, 240.0));
                    let cell_box = |cell: usize| {
                        let (column, row) = ((cell % 9) as f32, (cell / 9) as f32);
                        [
                            62.0 + 9.0 + column * 18.0,
                            52.0 + 18.0 + row * 18.0,
                            16.0,
                            16.0,
                        ]
                    };
                    let sword = game
                        .item_from_snbt(r#"{id:"minecraft:diamond_sword",count:1,components:{"minecraft:custom_name":"Blade"}}"#)
                        .unwrap()
                        .try_into_engine(game.items())
                        .unwrap();
                    // The bottom scroll position starts on row three, with three empty cells at the end.
                    let tab = game.client.creative_screen.0.selected_index();
                    let mut items = vec![ItemStack::new("minecraft:stone", 17); 60];
                    items[0] = sword;
                    items[1].count = 0;
                    items[18] = ItemStack::new("minecraft:dirt", 3);
                    game.client.creative_screen.0.tabs[tab].items = items;
                    game.client.creative_screen.0.forget_items();

                    // (item, count, custom name) of each cell, from the fixture above.
                    type Want = Option<(&'static str, u32, Option<Tag>)>;
                    let check = |game: &mut ClientGame<'_>,
                                 lp: &mut crate::game::ClientTurn,
                                 want: &dyn Fn(usize) -> Want| {
                        let at = game.at_ref(lp);
                        let host: &dyn mod_api::ClientHost = &at;
                        let menu = host.local_player().unwrap().container_menu(host).unwrap();
                        let cells = menu.creative_catalog(host).unwrap();
                        assert_eq!(cells.len(), 45);
                        for (cell, (rect, stack)) in cells.into_iter().enumerate() {
                            assert_eq!(rect, cell_box(cell), "cell {cell}");
                            let found = stack.as_ref().map(|s| (s.item(), s.count(), named(s)));
                            let want = want(cell).map(|(id, count, name)| (key(id), count, name));
                            assert_eq!(found, want, "cell {cell}");
                            game.client.cursor = (rect[0] + 8.0, rect[1] + 8.0);
                            assert_eq!(
                                ScreensClientHost::screen_hovered_stack(&game.at_ref(lp)),
                                stack,
                                "cell {cell}"
                            );
                        }
                    };
                    check(game, lp, &|cell| match cell {
                        0 => Some((
                            "minecraft:diamond_sword",
                            1,
                            Some(Tag::String("Blade".into())),
                        )),
                        1 => None,
                        18 => Some(("minecraft:dirt", 3, None)),
                        _ => Some(("minecraft:stone", 17, None)),
                    });
                    game.client.creative_screen.0.scroll = 1.0;
                    check(game, lp, &|cell| match cell {
                        0 => Some(("minecraft:dirt", 3, None)),
                        42.. => None,
                        _ => Some(("minecraft:stone", 17, None)),
                    });

                    let generation = game.client.remote.as_ref().unwrap().menu.generation;
                    let stale =
                        mod_api::__private::game::menu_ref(menu.fields().player, 0, generation + 1);
                    let at = game.at_ref(lp);
                    let host: &dyn mod_api::ClientHost = &at;
                    assert_eq!(stale.creative_catalog(host), None, "stale handle");

                    creative_tab(game, |t| t.inventory);
                    let at = game.at_ref(lp);
                    let host: &dyn mod_api::ClientHost = &at;
                    assert_eq!(
                        menu.creative_catalog(host),
                        Some(Vec::new()),
                        "inventory tab"
                    );

                    game.client.screen = super::super::Screen::Inventory;
                    let at = game.at_ref(lp);
                    let host: &dyn mod_api::ClientHost = &at;
                    assert_eq!(menu.creative_catalog(host), None, "inventory screen");

                    game.client.screen = super::super::Screen::Creative;
                    search_only_stone(&mut game.client.creative_screen.0);
                    check(game, lp, &|cell| {
                        (cell == 0).then_some(("minecraft:stone", 17, None))
                    });
                });
            },
        );
    }

    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn number_key_swaps_predict_with_the_undisplayed_hotbar() {
        use sunrise_gameplay_common::game::inventory_slots::MOD_MENU_SLOT_BASE;

        with_panel_here(1, |game, lp, _| {
            open_panel(game, lp);
            let slot = MOD_MENU_SLOT_BASE;
            assert_eq!(game.slots(lp), [slot]);
            let held = ItemStack::new("minecraft:stone", 5);
            let stored = ItemStack::new("minecraft:dirt", 2);
            lp.common.pl.inventory[2] = Some(held.clone());
            *game.slot_mut(lp, slot) = Some(stored.clone());
            assert!(game.menu_ops(lp, &[(Some(slot), 2, Input::Swap)]));
            assert_eq!(lp.common.pl.inventory[2], Some(stored));
            assert_eq!(*game.slot_mut(lp, slot), Some(held));
            assert_eq!(game.slots(lp), [slot]);
        });
    }

    #[cfg(test)]
    #[test]
    fn client_click_actions_encode_vanilla_ops() {
        let actions = [
            MenuClick::Pickup {
                slot: Some(36),
                button: MouseButton::Left,
            },
            MenuClick::Pickup {
                slot: None,
                button: MouseButton::Right,
            },
            MenuClick::QuickMove { slot: 9 },
            MenuClick::Swap {
                slot: 9,
                with: SwapWith::Hotbar(8),
            },
            MenuClick::Swap {
                slot: 9,
                with: SwapWith::Offhand,
            },
            MenuClick::Clone { slot: 9 },
            MenuClick::Throw {
                slot: 9,
                whole_stack: false,
            },
            MenuClick::Throw {
                slot: 9,
                whole_stack: true,
            },
            MenuClick::PickupAll { slot: 9 },
        ];
        assert_eq!(
            client_click_ops("inventory", &actions, true),
            Some(vec![
                (Some(0), 0, Input::Pickup),
                (None, 1, Input::Pickup),
                (Some(9), 0, Input::QuickMove),
                (Some(9), 8, Input::Swap),
                (Some(9), 40, Input::Swap),
                (Some(9), 2, Input::Clone),
                (Some(9), 0, Input::Throw),
                (Some(9), 1, Input::Throw),
                (Some(9), 0, Input::PickupAll),
            ])
        );
        for (kind, mode, creative) in [
            (DragKind::Split, 0, false),
            (DragKind::One, 4, false),
            (DragKind::Clone, 8, true),
        ] {
            assert_eq!(
                client_click_ops(
                    "inventory",
                    &[
                        MenuClick::Drag {
                            kind,
                            slots: vec![36, 9]
                        },
                        MenuClick::QuickMove { slot: 9 },
                    ],
                    creative
                ),
                Some(vec![
                    (None, mode, Input::QuickCraft),
                    (Some(0), mode + 1, Input::QuickCraft),
                    (Some(9), mode + 1, Input::QuickCraft),
                    (None, mode + 2, Input::QuickCraft),
                    (Some(9), 0, Input::QuickMove),
                ])
            );
        }
    }

    #[cfg(test)]
    #[test]
    fn client_click_actions_refuse_invalid_batches_before_prediction() {
        assert!(client_click_ops("inventory", &[], false).is_none());
        for invalid in [
            MenuClick::QuickMove { slot: 46 },
            MenuClick::QuickMove { slot: usize::MAX },
            MenuClick::Swap {
                slot: 9,
                with: SwapWith::Hotbar(9),
            },
            MenuClick::Swap {
                slot: 9,
                with: SwapWith::Hotbar(u8::MAX),
            },
            MenuClick::Clone { slot: 9 },
            MenuClick::Drag {
                kind: DragKind::Clone,
                slots: vec![9],
            },
            MenuClick::Drag {
                kind: DragKind::Split,
                slots: vec![9, usize::MAX],
            },
        ] {
            assert!(
                client_click_ops(
                    "inventory",
                    &[MenuClick::QuickMove { slot: 9 }, invalid,],
                    false
                )
                .is_none()
            );
        }
        assert!(
            client_click_ops("unsupported", &[MenuClick::QuickMove { slot: 0 }], true).is_none()
        );
    }

    pub fn guest() -> Guest {
        let (tx, _) = std::sync::mpsc::channel();
        let mut g = Guest::new(
            sunrise_sim::lan::TestSlab::new().alloc(),
            Joined {
                conn: 1,
                uuid: 123,
                name: "guest".into(),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:1".parse().unwrap(),
                expected: false,
            },
            1,
            [0.0; 3],
            10,
        );
        g.placed = true;
        g
    }

    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn quick_craft_slot_count_and_cancel_cover_takeover_split_and_next_click() {
        use mod_api::prelude::{MenusClientBackend, MenusClientBackendMut};
        sunrise_gameplay_common::game::in_own_process(
            "game::client_side::native_menu_refs::tests::quick_craft_slot_count_and_cancel_cover_takeover_split_and_next_click",
            || {
                with_panel_here(0, |game, lp, _| {
                    let _window = offscreen_window(game, lp);
                    let batch = window_batch(game);
                    game.client.screen = super::super::Screen::Inventory;
                    let player = game.local_player().unwrap();
                    let menu = game.player_container_menu(lp, player).unwrap();
                    let stale = mod_api::__private::game::menu_ref(
                        player,
                        menu.fields().window,
                        menu.fields().generation + 1,
                    );

                    // No active drag: count is None and cancel is a no-op.
                    assert_eq!(
                        MenusClientBackend::menu_quick_craft_slot_count(&game.at_ref(lp), menu),
                        None
                    );
                    assert!(!MenusClientBackendMut::menu_cancel_quick_craft(
                        &mut game.at(lp),
                        menu
                    ));
                    assert_eq!(
                        MenusClientBackend::menu_quick_craft_slot_count(&game.at_ref(lp), stale),
                        None
                    );
                    assert!(!MenusClientBackendMut::menu_cancel_quick_craft(
                        &mut game.at(lp),
                        stale
                    ));

                    let move_to_slot = |game: &mut crate::game::ClientGame<'_>,
                                        lp: &mut crate::game::ClientTurn,
                                        slot: usize| {
                        let (ox, oy) = game.inventory_origin(lp, &batch);
                        let (x, y) = game.slot_position(lp, slot);
                        game.client.cursor = (ox + x + 8.0, oy + y + 8.0);
                    };

                    // 1. Takeover before the second accepted slot:
                    // Press LMB with carried stack over slot 9 -> 1 accepted slot -> cancel -> release does not commit.
                    let stone = ItemStack::new("minecraft:stone", 10);
                    lp.common.pl.carried = Some(stone.clone());
                    move_to_slot(game, lp, 9);
                    assert!(game.inventory_press(lp, false));
                    assert_eq!(
                        MenusClientBackend::menu_quick_craft_slot_count(&game.at_ref(lp), menu),
                        Some(1)
                    );
                    assert!(!MenusClientBackendMut::menu_cancel_quick_craft(
                        &mut game.at(lp),
                        stale
                    ));
                    assert!(MenusClientBackendMut::menu_cancel_quick_craft(
                        &mut game.at(lp),
                        menu
                    ));
                    assert_eq!(
                        MenusClientBackend::menu_quick_craft_slot_count(&game.at_ref(lp), menu),
                        None
                    );
                    assert!(!MenusClientBackendMut::menu_cancel_quick_craft(
                        &mut game.at(lp),
                        menu
                    ));
                    // Physical release reaches normal cleanup and is swallowed without moving items.
                    assert!(game.inventory_mouse_release(lp, false));
                    assert_eq!(lp.common.pl.carried, Some(stone.clone()));
                    assert_eq!(lp.common.pl.inventory[9], None);

                    // 2. Next independent click after cancellation works cleanly:
                    // Press & release LMB over slot 10 places the carried stack there.
                    move_to_slot(game, lp, 10);
                    assert!(game.inventory_press(lp, false));
                    assert_eq!(
                        MenusClientBackend::menu_quick_craft_slot_count(&game.at_ref(lp), menu),
                        Some(1)
                    );
                    assert!(!game.inventory_mouse_release(lp, false));
                    assert_eq!(lp.common.pl.carried, None);
                    assert_eq!(lp.common.pl.inventory[10], Some(stone.clone()));

                    // 3. Ordinary splitting after the second accepted slot:
                    // Carry 10 stone, press on slot 11 (1 slot), drag to slot 12 (2 slots), release -> 5 each.
                    lp.common.pl.inventory[10] = None;
                    lp.common.pl.carried = Some(stone);
                    move_to_slot(game, lp, 11);
                    assert!(game.inventory_press(lp, false));
                    assert_eq!(
                        MenusClientBackend::menu_quick_craft_slot_count(&game.at_ref(lp), menu),
                        Some(1)
                    );
                    move_to_slot(game, lp, 12);
                    assert!(game.inventory_drag_move(lp));
                    assert_eq!(
                        MenusClientBackend::menu_quick_craft_slot_count(&game.at_ref(lp), menu),
                        Some(2)
                    );
                    assert!(!game.inventory_mouse_release(lp, false));
                    assert_eq!(
                        MenusClientBackend::menu_quick_craft_slot_count(&game.at_ref(lp), menu),
                        None
                    );
                    assert_eq!(lp.common.pl.carried, None);
                    assert_eq!(
                        lp.common.pl.inventory[11],
                        Some(ItemStack::new("minecraft:stone", 5))
                    );
                    assert_eq!(
                        lp.common.pl.inventory[12],
                        Some(ItemStack::new("minecraft:stone", 5))
                    );
                });
            },
        );
    }
}

use sunrise_gameplay_common::game::game_mode_common::GameModeCommonGameExt1 as _;

#[cfg(test)]
use sunrise_gameplay_common::game::native_give_stack::NativeGiveStackGameExt1 as _;

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;
