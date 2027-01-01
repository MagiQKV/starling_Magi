//! Starling's part of creative_screen.rs, out of Sunrise's file (tools/starling/move_out.py): what Starling
//! adds there lives here, so a sync with Sunrise meets only the `mod` line.
#![allow(clippy::wildcard_imports)]

#[allow(unused_imports)]
use super::*;
use crate::game::client_side::creative_shift::CREATIVE_SHIFT;

impl crate::game::ClientGame<'_> {
    /// Whether GUI position `p` is on an item tab's grid of items, between its cells or a little
    /// past them (`Creative::on_item_grid`). Bedrock Inventory's item window has it whichever of
    /// its windows is worked with.
    pub(in crate::game) fn creative_catalog_at(&self, batch: &HudBatch, p: (f32, f32)) -> bool {
        let (x, y) = batch.centered_origin(Creative::WIDTH, Creative::HEIGHT);
        let x = if CREATIVE_SHIFT.get() != 0.0 {
            x - BEDROCK_SHIFT
        } else if self.creative_tab_open() {
            x
        } else {
            return false;
        };
        Creative::on_item_grid((p.0 - x, p.1 - y), self.client.creative_screen.0.shown_rows)
    }

    /// A carried stack put down on an item tab's grid off its cells: the click of an empty cell
    /// (`CreativeModeInventoryScreen.slotClicked`), which deletes it, or one of it with the right
    /// button. Its release clicks nothing more.
    pub(super) fn creative_empty_cell_click(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        right: bool,
    ) {
        // Through `common` (as menu_clicks_client.rs): the catalog's borrow and the carried
        // stack's are of different fields, not of the whole game.
        let catalog = self
            .common
            .server_items
            .as_deref()
            .unwrap_or_else(|| self.common.res.items());
        let max = |s: &ItemStack| catalog.get(&s.item).map_or(64, |i| i.max_stack);
        sunrise_client::creative::click_display(
            &mut lp.common.pl.carried,
            None,
            max,
            i32::from(right),
            sunrise_client::menu::Input::Pickup,
        );
        self.client.inv_drag = None;
        self.client.inv_clicks.skip_release();
    }

    /// A finger lets go over Bedrock Inventory's item window with a stack it brought from the
    /// inventory window (the one its press held): the stack goes back to the tab, as on Bedrock,
    /// clicked on the cell under it or, between the cells, on an empty one. True when it did.
    pub(in crate::game) fn creative_catalog_release(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        right: bool,
    ) -> bool {
        if self.client.screen != Screen::Creative
            || !self.has_touch()
            || self.client.bedrock_items.is_none()
            || lp.common.pl.carried.is_none()
        {
            return false;
        }
        let Some(size) = self
            .client
            .renderer
            .0
            .as_ref()
            .map(|r| [r.config.width, r.config.height])
        else {
            return false;
        };
        let batch = self.interface_batch(size);
        if !self.creative_catalog_at(&batch, self.client.cursor) {
            return false;
        }
        // The press's drag ends here, and the item window takes the release.
        self.client.inv_drag = None;
        self.client.inv_clicks.cancel_drag();
        self.bedrock_side(lp, self.client.cursor.0, batch.width);
        match self.slot_at(lp, &batch, self.client.cursor.0, self.client.cursor.1) {
            Some(slot) => {
                self.click_open_inventory(
                    lp,
                    Some(slot),
                    i32::from(right),
                    sunrise_client::menu::Input::Pickup,
                );
            }
            None => self.creative_empty_cell_click(lp, right),
        }
        true
    }
}

impl crate::game::ClientGame<'_> {
    /// Bedrock Inventory: the window of the two the rest of the game works with, the inventory's
    /// (`panel`) or the item tab's, for a GUI `width` wide. Too narrow for both, or with the Survival
    /// Inventory tab chosen, there is one window, in the middle, as without it.
    pub(super) fn bedrock_show(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        panel: bool,
        width: f32,
    ) {
        let screen = &mut self.client.creative_screen.0;
        let items = self.client.bedrock_items.unwrap_or(screen.selected_index());
        let inventory = screen.tabs.iter().position(|t| t.inventory);
        let both = self.client.settings.extras.bedrock_inventory()
            && self.client.screen == Screen::Creative
            && width >= BEDROCK_SHIFT * 2.0 + Creative::WIDTH
            && screen.tabs.get(items).is_some_and(|t| !t.inventory);
        screen.shown_rows = if both && inventory.is_some() { 6 } else { 5 };
        match inventory.filter(|_| both) {
            Some(inventory) if panel => {
                self.client.bedrock_items = Some(items);
                screen.show(inventory);
                CREATIVE_SHIFT.set(BEDROCK_SHIFT);
            }
            Some(_) => {
                self.client.bedrock_items = None;
                screen.show(items);
                CREATIVE_SHIFT.set(-BEDROCK_SHIFT);
            }
            None => {
                self.client.bedrock_items = None;
                screen.show(items);
                CREATIVE_SHIFT.set(0.0);
            }
        }
        // The switch happens inside the touch or click that hit-tests next (`slot_at`), which
        // reads the screen's build: build it now for the window just chosen, not at the next
        // frame, or the touch finds no slot there and counts as outside the window (a drop).
        self.build_screen(lp);
    }

    /// The window the GUI position `x` is over becomes the one worked with; a stack being shared
    /// out stays in the one it started in.
    pub(in crate::game) fn bedrock_side(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        x: f32,
        width: f32,
    ) {
        if self.client.inv_drag.is_none() {
            self.bedrock_show(lp, x >= width / 2.0, width);
        }
    }

    /// The window that shows `slot` becomes the one worked with.
    pub(in crate::game) fn bedrock_for_slot(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        slot: usize,
    ) {
        if CREATIVE_SHIFT.get() == 0.0 {
            return;
        }
        let width = self.interface_batch(self.touch_size()).width;
        self.bedrock_show(lp, slot < Creative::DISPLAY, width);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `CreativeModeInventoryScreen.slotClicked` clicks the player's own InventoryMenu on the
    /// Survival Inventory tab, its crafting result too (Bedrock Inventory shows the grid).
    #[test]
    #[ignore = "needs prepared resources in SUNRISE_TEST_RESOURCES"]
    fn the_inventory_tab_takes_the_crafting_result() {
        crate::game::client_side::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                game.client.screen = Screen::Creative;
                let creative = &mut game.client.creative_screen.0;
                let inventory = creative
                    .tab_headers()
                    .iter()
                    .position(|tab| tab.inventory)
                    .unwrap();
                creative.select(inventory);
                lp.common.pl.craft_size = 2;
                lp.common.pl.craft_grid[0] = Some(ItemStack::new("minecraft:oak_log", 1));
                let pickup = sunrise_sim::menu::Input::Pickup;
                assert!(game.click_open_inventory(lp, Some(200), 0, pickup));
                assert_eq!(
                    lp.common.pl.carried,
                    Some(ItemStack::new("minecraft:oak_planks", 4))
                );
                assert_eq!(lp.common.pl.craft_grid[0], None);
            });
        });
    }
}
