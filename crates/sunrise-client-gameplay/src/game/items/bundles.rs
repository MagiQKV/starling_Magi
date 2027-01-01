//! `BundleMouseActions`: the wheel over a bundle in a container screen selects
//! one of the items it shows, which a click that takes one out of it then takes
//! (`BundleContents.Mutable.removeOne`). Moving off the bundle clears the
//! selection. On a server the selection is sent to it (`ServerboundSelectBundleItemPacket`).
use super::Screen;
use sunrise_client::mouse::ScrollWheelHandler;
use sunrise_items::bundle::{Contents, toggle_selected};
use sunrise_protocol::packets::play::{self, Serverbound as S};

#[derive(Default)]
pub(in crate::game) struct BundleMouse {
    wheel: ScrollWheelHandler,
    /// The slot under the cursor at the last tick (`AbstractContainerScreen.hoveredSlot`).
    hovered: Option<usize>,
}

/// Whether `screen` is an `AbstractContainerScreen`, whose `mouseScrolled` first offers
/// the wheel to the hovered slot's `ItemSlotMouseAction`s (the bundle's), and whose
/// `onStopHovering` clears the selection: the inventory and container menus, and
/// `CreativeModeInventoryScreen`, which scrolls its items only when no bundle took
/// the wheel.
pub(in crate::game::client_side) fn takes_bundle_wheel(screen: Screen) -> bool {
    matches!(screen, Screen::Inventory | Screen::Creative)
}

impl crate::game::ClientGame<'_> {
    /// A slot a bundle can be selected in: the player's inventory and off hand in any
    /// menu (#4436: a crafting table's, an enchanting table's...), and a container's own
    /// slots. A server only knows those in chest-like menus.
    fn bundle_slot(&mut self, lp: &mut crate::game::ClientTurn, slot: usize) -> bool {
        slot < 36
            || slot == 504
            || (sunrise_gameplay_common::game::inventory_slots::container_slot_index(slot)
                .is_some()
                && self.remote_storage_open()
                && self.slots(lp).contains(&slot))
    }

    /// `BundleMouseActions.onMouseScrolled`: the wheel over a bundle moves the selection
    /// through the items its tooltip shows. True when the bundle took the wheel.
    pub(in crate::game::client_side) fn bundle_scroll(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        x: f64,
        y: f64,
    ) -> bool {
        let Some(slot) = self.inventory_target(lp).0 else {
            return false;
        };
        if !self.bundle_slot(lp, slot) {
            return false;
        }
        let stack = self.slot_mut(lp, slot).clone();
        let items = self.items();
        let Some(bundle) = stack.filter(|s| items.get(&s.item).is_some_and(|i| i.bundle)) else {
            return false;
        };
        let shown = Contents::of(items, &bundle).map_or(0, |c| c.shown_count());
        if shown == 0 {
            return false;
        }
        let (wheel_x, wheel_y) = self.client.bundle_mouse.wheel.on_mouse_scroll(x, y);
        let wheel = if wheel_y == 0 { -wheel_x } else { wheel_y };
        if wheel != 0 {
            let selected = bundle.data().map_or(-1, |d| d.bundle_selected.0);
            let next = ScrollWheelHandler::next_selection(f64::from(wheel), selected, shown as i32);
            if next != selected {
                self.select_bundle(lp, slot, next);
            }
        }
        true
    }

    /// `BundleMouseActions.toggleSelectedBundleItem`: the stack here and, on a server, there.
    fn select_bundle(&mut self, lp: &mut crate::game::ClientTurn, slot: usize, index: i32) {
        let res = self.res.clone();
        if let Some(stack) = self.slot_mut(lp, slot) {
            toggle_selected(res.items(), stack, index);
        }
        if self.client.remote.is_some() {
            let (_, menu) = self.remote_menu();
            if let Some(menu_slot) = Self::menu_slot_index(&menu, slot) {
                self.send(
                    lp,
                    S::SelectBundleItem(play::SelectBundleItem {
                        slot: menu_slot as i32,
                        index,
                    }),
                );
            }
        }
    }

    /// `BundleMouseActions.unselectedBundleItem` for the bundle in `slot`, if it has a selection.
    pub(in crate::game::client_side) fn unselect_bundle(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        slot: usize,
    ) {
        if !self.bundle_slot(lp, slot) {
            return;
        }
        let selected = self
            .slot_mut(lp, slot)
            .as_ref()
            .and_then(|s| s.data())
            .is_some_and(|d| d.bundle_selected.0 >= 0);
        if selected {
            self.select_bundle(lp, slot, -1);
        }
    }

    /// `AbstractContainerScreen.onStopHovering` (and `onClose`): leaving a slot, or the
    /// screen, clears the bundle's selection.
    pub(in crate::game::client_side) fn tick_bundle_hover(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        let now = if takes_bundle_wheel(self.client.screen) {
            self.inventory_target(lp).0
        } else {
            None
        };
        if let Some(left) = std::mem::replace(&mut self.client.bundle_mouse.hovered, now)
            && Some(left) != now
        {
            self.unselect_bundle(lp, left);
        }
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

#[cfg(test)]
mod tests {
    use super::*;

    /// `CreativeModeInventoryScreen.mouseScrolled` calls `AbstractContainerScreen`'s
    /// first: a bundle under the cursor takes the wheel there too (#3211).
    #[test]
    fn container_screens_offer_the_wheel_to_bundles() {
        assert!(takes_bundle_wheel(Screen::Inventory));
        assert!(takes_bundle_wheel(Screen::Creative));
        for screen in [
            Screen::Playing,
            Screen::Chat,
            Screen::Paused,
            Screen::Options,
        ] {
            assert!(!takes_bundle_wheel(screen));
        }
    }
}
