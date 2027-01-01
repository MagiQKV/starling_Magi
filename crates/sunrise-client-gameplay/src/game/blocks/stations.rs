//! Workstation menus in the game: enchanting table, anvil, grindstone,
//! smithing table, stonecutter and the brewing stand screen. Layouts, sprites,
//! colours and sounds follow the vanilla screens (`EnchantmentScreen`,
//! `AnvilScreen`, `GrindstoneScreen`, `SmithingScreen`, `StonecutterScreen`,
//! `BrewingStandScreen`); item rules live in `sunrise_client::stations`.

#[path = "stations/anvil.rs"]
pub(in crate::game) mod anvil;
#[path = "stations/draw.rs"]
pub(in crate::game) mod draw;
#[path = "stations/tooltip.rs"]
pub mod tooltip;
use super::smithing_icons::smithing_slot_icons;
pub(in crate::game) struct EngineTooltipLines<'a>(
    pub(in crate::game) &'a mut Vec<(sunrise_game_data::text::Text, u32)>,
);

impl mod_api::TooltipLinesAccess for EngineTooltipLines<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn color(&self, index: usize) -> Option<u32> {
        self.0.get(index).map(|&(_, color)| color)
    }

    fn get(&self, index: usize) -> Option<Result<(mod_api::Text, u32), mod_api::TextFormError>> {
        self.0.get(index).map(TryIntoApi::try_into_api)
    }

    fn push(&mut self, text: mod_api::Text, color: u32) -> Result<(), mod_api::TextFormError> {
        self.0.push((text.try_into_engine(&())?, color));
        Ok(())
    }

    fn insert(
        &mut self,
        index: usize,
        text: mod_api::Text,
        color: u32,
    ) -> Result<bool, mod_api::TextFormError> {
        if index > self.0.len() {
            return Ok(false);
        }
        self.0.insert(index, (text.try_into_engine(&())?, color));
        Ok(true)
    }

    fn set(
        &mut self,
        index: usize,
        text: mod_api::Text,
        color: u32,
    ) -> Result<bool, mod_api::TextFormError> {
        if index >= self.0.len() {
            return Ok(false);
        }
        let converted = text.try_into_engine(&())?;
        self.0[index] = (converted, color);
        Ok(true)
    }

    fn set_color(&mut self, index: usize, color: u32) -> bool {
        let Some((_, slot)) = self.0.get_mut(index) else {
            return false;
        };
        *slot = color;
        true
    }

    fn remove(
        &mut self,
        index: usize,
    ) -> Option<Result<(mod_api::Text, u32), mod_api::TextFormError>> {
        if index >= self.0.len() {
            return None;
        }
        let removed = self.0.remove(index);
        Some(removed.try_into_api())
    }

    fn pop(&mut self) -> Option<Result<(mod_api::Text, u32), mod_api::TextFormError>> {
        self.0.pop().map(|removed| removed.try_into_api())
    }

    fn clear(&mut self) {
        self.0.clear();
    }

    fn truncate(&mut self, len: usize) {
        self.0.truncate(len);
    }

    fn swap(&mut self, a: usize, b: usize) -> bool {
        if a >= self.0.len() || b >= self.0.len() {
            return false;
        }
        self.0.swap(a, b);
        true
    }
}

pub(in crate::game::client_side) fn tooltip_position(
    (x, y): (f32, f32),
    (width, height): (f32, f32),
    (w, h): (f32, f32),
) -> (f32, f32) {
    let pos = mod_api::ClientTooltipPositioner::position_tooltip(
        &mod_api::DefaultTooltipPositioner,
        [width as i32, height as i32],
        [x.round() as i32, y.round() as i32],
        [w.ceil() as i32, h.ceil() as i32],
    );
    (pos[0] as f32, pos[1] as f32)
}

use super::Screen;
use mod_api::TooltipElement;
use std::cell::Cell;
#[allow(unused_imports)]
use sunrise_client::hud::{HudBatch, rgba};
#[cfg(feature = "client")]
use sunrise_core::random::{LegacyRandom, RandomSource};
#[allow(unused_imports)]
use sunrise_game_data::text::Text;
use sunrise_gameplay_common::game::api_values::{TryIntoApi, TryIntoEngine};
#[allow(unused_imports)]
use sunrise_items::items::ItemStack;
#[allow(unused_imports)]
use sunrise_level::{brewing, containers::BlockEntity};
#[allow(unused_imports)]
use sunrise_sim::{
    block_entity_item,
    stations::{self, AnvilResult},
};

thread_local! {
    pub(in crate::game) static IN_TOOLTIP_BUILD: Cell<bool> = const { Cell::new(false) };
}

pub(in crate::game) struct TooltipBuildGuard;

impl Drop for TooltipBuildGuard {
    fn drop(&mut self) {
        IN_TOOLTIP_BUILD.set(false);
    }
}

#[cfg(all(test, feature = "client"))]
pub(in crate::game) use super::stations_client::{CyclingSlot, EnchantBook, rename_box};
#[cfg(feature = "client")]
pub(in crate::game) use super::stations_client::{EMPTY_TEMPLATE_ICONS, StationUi};
pub(in crate::game) use sunrise_gameplay_common::game::stations_common::{
    INPUT, Kind, RESULT, Station,
};

/// `StonecutterScreen.getOffscreenRows`: the recipe rows below the 4x3 grid.
pub(in crate::game::client_side) fn stonecutter_offscreen_rows(recipes: usize) -> i32 {
    recipes.div_ceil(4) as i32 - 3
}
/// `startIndex` for a scroller position: the first recipe of the nearest row.
pub(in crate::game::client_side) fn stonecutter_start(recipes: usize, offs: f32) -> usize {
    ((offs * stonecutter_offscreen_rows(recipes) as f32 + 0.5) as i32).max(0) as usize * 4
}
/// `StonecutterScreen.mouseDragged`: the scroller position under the cursor,
/// `y` relative to the GUI origin (the 54-px track starts at 14).
pub(in crate::game::client_side) fn stonecutter_drag_offs(y: f32) -> f32 {
    ((y - 14.0 - 7.5) / (54.0 - 15.0)).clamp(0.0, 1.0)
}

/// The 108x19 enchantment button `i` (relative to the GUI origin).
pub(in crate::game::client_side) fn enchant_button(i: usize) -> (f32, f32, f32, f32) {
    (60.0, 14.0 + 19.0 * i as f32, 108.0, 19.0)
}
pub(in crate::game::client_side) fn inside(p: (f32, f32), x: f32, y: f32, w: f32, h: f32) -> bool {
    p.0 >= x && p.1 >= y && p.0 < x + w && p.1 < y + h
}
/// `EnchantmentNames` word list.
pub(in crate::game) const WORDS: &[&str] = &[
    "the",
    "elder",
    "scrolls",
    "klaatu",
    "berata",
    "niktu",
    "xyzzy",
    "bless",
    "curse",
    "light",
    "darkness",
    "fire",
    "air",
    "earth",
    "water",
    "hot",
    "dry",
    "cold",
    "wet",
    "ignite",
    "snuff",
    "embiggen",
    "twist",
    "shorten",
    "stretch",
    "fiddle",
    "destroy",
    "imbue",
    "galvanize",
    "enchant",
    "free",
    "limited",
    "range",
    "of",
    "towards",
    "inside",
    "sphere",
    "cube",
    "self",
    "other",
    "ball",
    "mental",
    "physical",
    "grow",
    "shrink",
    "demon",
    "elemental",
    "spirit",
    "animal",
    "creature",
    "beast",
    "humanoid",
    "undead",
    "fresh",
    "stale",
    "phnglui",
    "mglwnafh",
    "cthulhu",
    "rlyeh",
    "wgahnagl",
    "fhtagn",
    "baguette",
];
pub(in crate::game) const GREY: u32 = 0xFF40_4040;
pub(in crate::game::client_side) fn argb(c: i32) -> u32 {
    let c = c as u32;
    rgba(
        (c >> 16 & 255) as u8,
        (c >> 8 & 255) as u8,
        (c & 255) as u8,
        (c >> 24 & 255) as u8,
    )
}

/// A text style's `0xRRGGBB` colour from a HUD colour (`rgba`).
pub(in crate::game::client_side) fn rgb_of(rgba: u32) -> u32 {
    (rgba & 0xFF) << 16 | (rgba >> 8 & 0xFF) << 8 | (rgba >> 16 & 0xFF)
}
#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// `EnchantmentScreen.containerTick`'s `tickBook` for an open enchanting table.
    pub(in crate::game::client_side) fn tick_enchanting_book(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        if let Some((s, ui)) = self
            .station_and_ui_mut(lp)
            .filter(|(s, _)| s.kind == Kind::Enchanting)
        {
            let costs = s.offers.costs;
            ui.book.tick(s.inputs[0].as_ref(), costs);
        }
    }
    pub(in crate::game::client_side) fn brewing_open(&self, lp: &crate::game::ClientTurn) -> bool {
        matches!(
            self.container_kind(&lp.common),
            Some(BlockEntity::Brewing(_))
        )
    }
    pub(in crate::game::client_side) fn station_slots(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<Vec<usize>> {
        let mut v: Vec<usize> = (0..36).collect();
        if self.brewing_open(lp) {
            v.extend(300..305);
            return Some(v);
        }
        let s = lp.common.pl.station.as_ref()?;
        v.extend((0..s.inputs.len()).map(|i| INPUT + i));
        if s.kind.result_pos().is_some() {
            v.push(RESULT);
        }
        Some(v)
    }
    /// How many slots `station_slots` lists, counted without building it
    /// (`Game::slot_count` asks every frame): same branches, same order.
    pub(in crate::game::client_side) fn station_slot_count(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<usize> {
        if self.brewing_open(lp) {
            return Some(36 + 5);
        }
        let s = lp.common.pl.station.as_ref()?;
        Some(36 + s.inputs.len() + usize::from(s.kind.result_pos().is_some()))
    }
    pub(in crate::game::client_side) fn station_slot_position(
        &self,
        lp: &crate::game::ClientTurn,
        i: usize,
    ) -> Option<(f32, f32)> {
        if self.brewing_open(lp) && (300..305).contains(&i) {
            return Some(
                [
                    (56.0, 51.0),
                    (79.0, 58.0),
                    (102.0, 51.0),
                    (79.0, 17.0),
                    (17.0, 17.0),
                ][i - 300],
            );
        }
        let s = lp.common.pl.station.as_ref()?;
        if s.kind == Kind::Merchant && i < 36 {
            return Some(crate::game::client_side::trading_client::inventory_slot(i));
        }
        if s.kind == Kind::Beacon {
            return super::beacon::slot_position(i);
        }
        match i {
            RESULT => s.kind.result_pos(),
            _ if i >= INPUT && i < INPUT + s.inputs.len() => Some(s.kind.input_pos(i - INPUT)),
            _ => None,
        }
    }
    pub(in crate::game::client_side) fn station_slot<'a>(
        &'a self,
        lp: &'a crate::game::ClientTurn,
        i: usize,
    ) -> &'a Option<ItemStack> {
        match lp.common.pl.station.as_ref() {
            Some(s) if i == RESULT => &s.result,
            Some(s) if i >= INPUT && i < INPUT + s.inputs.len() => &s.inputs[i - INPUT],
            _ => &self.common.scratch_slot,
        }
    }
    pub(in crate::game::client_side) fn station_slot_mut<'a>(
        &'a mut self,
        lp: &'a mut crate::game::ClientTurn,
        i: usize,
    ) -> &'a mut Option<ItemStack> {
        match lp.common.pl.station.as_mut() {
            Some(s) if i == RESULT => &mut s.result,
            Some(s) if i >= INPUT && i < INPUT + s.inputs.len() => &mut s.inputs[i - INPUT],
            _ => &mut self.common.scratch_slot,
        }
    }
    /// Apply the client anvil hook after vanilla `createResult`.
    pub(in crate::game::client_side) fn update_anvil_answer(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        s: &mut Station,
        name: &str,
    ) {
        if !mod_api::__private::listened(mod_api::HookId::AnvilUpdate) {
            return;
        }
        let Some(left) = s.inputs.first().and_then(Option::as_ref) else {
            return;
        };
        let inputs = sunrise_sim::menu::AnvilUpdateInputs {
            left,
            right: s.inputs.get(1).and_then(Option::as_ref),
            name: Some(name),
        };
        let (player, entity_id) = (self.own_uuid(lp), self.own_entity_id(lp));
        self.api_anvil_update(lp, player, entity_id, s.pos, inputs, &mut s.anvil);
    }
    /// Client arm of [`Game::side_station_changed`]: enchanting only clears
    /// offers without an enchantable item; anvil runs the client preview hook.
    pub(in crate::game) fn client_station_changed(&mut self, lp: &mut crate::game::ClientTurn) {
        let Some(mut s) = lp.common.pl.station.take() else {
            return;
        };
        let creative = lp.common.pl.creative;
        let (enchantments, data) = (
            std::sync::Arc::clone(self.item_enchantments()),
            self.stations(),
        );
        let items = self.items();
        match s.kind {
            // A server's table: its data slots carry the offers, and its
            // client menu only clears them without an enchantable item.
            Kind::Enchanting => {
                let enchantable = s.inputs[0]
                    .as_ref()
                    .is_some_and(|i| stations::is_enchantable(&enchantments, i));
                if !enchantable {
                    s.offers = Default::default();
                }
            }
            Kind::Anvil => {
                let name = self.common.anvil_item_name(&s);
                // createResult's getHoverName().getString(), as vanilla resolves it.
                let hover = s.inputs[0]
                    .as_ref()
                    .map(|i| {
                        sunrise_game_data::lang::returned_to_server(|| {
                            self.common.stack_hover_name_text(i).plain()
                        })
                    })
                    .unwrap_or_default();
                s.anvil = stations::anvil_result(
                    &enchantments,
                    items,
                    s.inputs[0].as_ref(),
                    s.inputs[1].as_ref(),
                    Some(&name),
                    &hover,
                    creative,
                );
                // AnvilUpdateEvent on a server's client menu, as on the server,
                // whenever createResult ran with a left input.
                if s.inputs.first().is_some_and(Option::is_some) && self.client.remote.is_some() {
                    self.update_anvil_answer(lp, &mut s, &name);
                }
                s.result = s.anvil.result.clone();
            }
            Kind::Grindstone => {
                s.result = stations::grindstone_result(
                    &self.common.loop_context,
                    &enchantments,
                    items,
                    s.inputs[0].as_ref(),
                    s.inputs[1].as_ref(),
                );
            }
            Kind::Smithing => {
                s.result = data.recipes.smithing_result(
                    &self.common.loop_context,
                    &data.enchantments,
                    s.inputs[0].as_ref(),
                    s.inputs[1].as_ref(),
                    s.inputs[2].as_ref(),
                );
            }
            // The menu engine keeps the merchant's result (Game::menu_session).
            Kind::Merchant => {}
            Kind::Beacon => {}
            // The menu engine keeps the cartography table's, the loom's and
            // the stonecutter's state (Game::menu_session).
            Kind::Cartography | Kind::Loom | Kind::Stonecutter => {}
        }
        lp.common.pl.station = Some(s);
    }
    /// Client arm of [`Game::side_combiner_take_effects`]: the server owns
    /// smithing sounds, XP levels, and anvil wear.
    pub(in crate::game) fn client_combiner_take_effects(
        &mut self,
        _kind: Kind,
        _pos: [i32; 3],
        _level_change: i32,
    ) -> bool {
        false
    }
    /// `Slot.mayPlace` and `getMaxStackSize` for station slots.
    pub(in crate::game::client_side) fn slot_rules(
        &self,
        lp: &crate::game::ClientTurn,
        slot: usize,
        stack: &ItemStack,
    ) -> (bool, u32) {
        if (sunrise_gameplay_common::mount_rules::SADDLE
            ..sunrise_gameplay_common::game::inventory_slots::MOD_MENU_SLOT_BASE)
            .contains(&slot)
        {
            return self.mount_slot_rules(slot, stack);
        }
        if let Some(BlockEntity::Crafter(c)) = self.common.container_kind(&lp.common)
            && (300..309).contains(&slot)
        {
            // CrafterSlot.mayPlace: not a disabled slot.
            return (!c.disabled[slot - 300], 64);
        }
        if (300..400).contains(&slot) && !self.brewing_open(lp) && self.refuses(lp, slot, stack) {
            // ShulkerBoxSlot.mayPlace.
            return (false, 64);
        }
        let Some(s) = lp.common.pl.station.as_ref() else {
            return (true, 64);
        };
        if slot < 36 {
            return (true, 64);
        }
        if slot == RESULT {
            return (false, 64);
        }
        (s.kind != Kind::Loom, 64)
    }
    /// `AbstractContainerMenu.doClick` PICKUP on a filtered slot.
    pub(in crate::game::client_side) fn click_filtered(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        slot: usize,
        right: bool,
    ) {
        let carried = lp.common.pl.carried.take();
        let current = self.slot_mut(lp, slot).take();
        let (new_slot, new_carried) = match (carried, current) {
            (None, None) => (None, None),
            (None, Some(mut s)) => {
                let take = if right { s.count.div_ceil(2) } else { s.count };
                s.count -= take;
                let taken = ItemStack {
                    count: take,
                    ..s.clone()
                };
                ((s.count > 0).then_some(s), Some(taken))
            }
            (Some(mut c), None) => {
                let (ok, cap) = self.slot_rules(lp, slot, &c);
                if ok {
                    let n = if right { 1 } else { c.count }.min(cap.min(self.common.max_stack(&c)));
                    let placed = ItemStack {
                        count: n,
                        ..c.clone()
                    };
                    c.count -= n;
                    (Some(placed), (c.count > 0).then_some(c))
                } else {
                    (None, Some(c))
                }
            }
            (Some(mut c), Some(mut s)) => {
                let (ok, cap) = self.slot_rules(lp, slot, &c);
                if ok && c.same_item_same_components(&s) {
                    let room = cap.min(self.common.max_stack(&s)).saturating_sub(s.count);
                    let n = if right { 1 } else { c.count }.min(room);
                    s.count += n;
                    c.count -= n;
                    (Some(s), (c.count > 0).then_some(c))
                } else if ok && c.count <= cap.min(self.common.max_stack(&c)) {
                    (Some(c), Some(s))
                } else if c.same_item_same_components(&s) {
                    let n = s
                        .count
                        .min(self.common.max_stack(&c).saturating_sub(c.count));
                    s.count -= n;
                    c.count += n;
                    ((s.count > 0).then_some(s), Some(c))
                } else {
                    (Some(s), Some(c))
                }
            }
        };
        *self.slot_mut(lp, slot) = new_slot;
        lp.common.pl.carried = new_carried;
    }
    /// `moveItemStackTo` over `targets` (menu order), merging first, then empty slots.
    pub(in crate::game::client_side) fn move_to(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        stack: &mut ItemStack,
        targets: &[usize],
        reverse: bool,
    ) -> bool {
        let order: Vec<usize> = if reverse {
            targets.iter().rev().copied().collect()
        } else {
            targets.to_vec()
        };
        let start = stack.count;
        if self.common.max_stack(stack) > 1 {
            for &t in &order {
                if stack.count == 0 {
                    break;
                }
                let (_, cap) = self.slot_rules(lp, t, stack);
                let max = cap.min(self.common.max_stack(stack));
                if let Some(s) = self.slot_mut(lp, t).as_mut()
                    && s.same_item_same_components(stack)
                {
                    let n = max.saturating_sub(s.count).min(stack.count);
                    s.count += n;
                    stack.count -= n;
                }
            }
        }
        for &t in &order {
            if stack.count == 0 {
                break;
            }
            let (ok, cap) = self.slot_rules(lp, t, stack);
            if self.slot_mut(lp, t).is_none() && (t < 36 || ok) {
                let n = cap.min(self.common.max_stack(stack)).min(stack.count);
                *self.slot_mut(lp, t) = Some(ItemStack {
                    count: n,
                    ..stack.clone()
                });
                stack.count -= n;
            }
        }
        stack.count != start
    }
    /// After a live client anvil session (`anvil_menu_session`): copy the final anvil state
    /// from `menu` into `self.station` and sync the rename box without re-running `createResult`
    /// or `anvil_update` a second time.
    pub(in crate::game::client_side) fn anvil_session_end(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        menu: &sunrise_sim::menu::Menu,
    ) {
        let Some((s, ui)) = self.station_and_ui_mut(lp) else {
            return;
        };
        if s.kind != Kind::Anvil {
            return;
        }
        s.anvil.cost = menu.data[0];
        s.anvil.repair_item_count_cost = menu.anvil.repair_count;
        s.anvil.only_renaming = menu.anvil.only_renaming;
        s.anvil.result = s.result.clone();
        if s.inputs[0] == ui.anvil_last {
            return;
        }
        // AnvilScreen.slotChanged: the box takes the input's getHoverName().getString(), a mod
        // item's Part asked as everywhere else, as vanilla's client names it.
        let input = s.inputs[0].clone();
        let name = input
            .as_ref()
            .map(|i| {
                sunrise_game_data::lang::returned_to_server(|| {
                    self.common.stack_hover_name_text(i).plain()
                })
            })
            .unwrap_or_default();
        if let Some((s, ui)) = self.station_and_ui_mut(lp) {
            ui.anvil_last = input;
            anvil::input_changed(s, ui, name);
        }
    }
    /// After an anvil or smithing click on the menu engine: the anvil's cost
    /// and state back into the station and the rename box following the
    /// input (`AnvilScreen.slotChanged`), then the rest of a taken result's
    /// `onTake` (the levels, the anvil's wear, the use sound) unless a
    /// server does it.
    pub(in crate::game::client_side) fn combiner_session_end(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        menu: &sunrise_sim::menu::Menu,
        anvil_created: bool,
        predicting: bool,
    ) {
        let Some(s) = lp.common.pl.station.as_mut() else {
            return;
        };
        let (pos, kind) = (s.pos, s.kind);
        if kind == Kind::Anvil {
            if anvil_created {
                s.anvil.cost = menu.data[0];
                s.anvil.repair_item_count_cost = menu.anvil.repair_count;
                s.anvil.only_renaming = menu.anvil.only_renaming;
                s.anvil.result = s.result.clone();
                self.station_after_input(lp);
            }
        } else {
            self.station_after_input(lp);
        }
        if !menu.combined || predicting {
            return;
        }
        if self.side_combiner_take_effects(lp, kind, pos, menu.level_change) {
            self.close_station_client(lp);
            self.set_screen(lp, Screen::Playing);
            self.capture(lp, true);
        }
    }
    /// Whether the result slot may be taken (`mayPickup`).
    pub(in crate::game::client_side) fn may_take_result(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> bool {
        let Some(s) = lp.common.pl.station.as_ref() else {
            return false;
        };
        match s.kind {
            Kind::Anvil => {
                (lp.common.pl.creative || lp.common.pl.experience.level >= s.anvil.cost)
                    && s.anvil.cost > 0
            }
            _ => true,
        }
    }
    /// `EnchantmentMenu.clickMenuButton`.
    pub(in crate::game::client_side) fn click_enchant(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        button: usize,
    ) {
        let Some(s) = lp.common.pl.station.as_ref() else {
            return;
        };
        let cost = s.offers.costs[button];
        let lapis_needed = button as u32 + 1;
        if s.inputs[0].is_none() {
            return;
        }
        let lapis = s.inputs[1].as_ref().map_or(0, |l| l.count);
        if lapis < lapis_needed && !lp.common.pl.creative {
            return;
        }
        if cost <= 0
            || (lp.common.pl.experience.level < lapis_needed as i32
                || lp.common.pl.experience.level < cost)
                && !lp.common.pl.creative
        {
            return;
        }
        if self.client.remote.is_some() {
            // EnchantmentScreen.mouseClicked: the client menu took it, the server enchants.
            self.remote_station_button(lp, button as i32);
        }
    }
    /// Mouse click while a station or the brewing stand is open. True when handled.
    /// A station's own buttons a controller can focus besides its slots
    /// (GUI origin relative): offers, patterns, effects, enchantments and
    /// stonecutter recipes.
    pub(in crate::game::client_side) fn station_targets(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Vec<[f32; 4]> {
        let Some((s, ui)) = self.station_and_ui(lp) else {
            return Vec::new();
        };
        match s.kind {
            Kind::Merchant => self.merchant_targets(lp),
            Kind::Loom => self.loom_targets(lp),
            Kind::Beacon => self.beacon_targets(),
            Kind::Enchanting => (0..3)
                .map(|i| {
                    let (x, y, w, h) = enchant_button(i);
                    [x, y, w, h]
                })
                .collect(),
            Kind::Stonecutter if s.inputs[0].is_some() => (ui.start
                ..(ui.start + 12).min(s.stone.recipes.len()))
                .map(|index| {
                    let p = index - ui.start;
                    [
                        52.0 + (p % 4) as f32 * 16.0,
                        14.0 + (p / 4) as f32 * 18.0,
                        16.0,
                        18.0,
                    ]
                })
                .collect(),
            _ => Vec::new(),
        }
    }
    /// Dispatch a click to the open station's own widgets (merchant trades, loom patterns,
    /// beacon buttons, enchanting buttons, stonecutter grid/scroller, anvil name field),
    /// returning `true` only when a station widget actually accepted the click.
    pub(in crate::game::client_side) fn station_widget_click(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        right: bool,
    ) -> bool {
        let Some(kind) = lp.common.pl.station.as_ref().map(|s| s.kind) else {
            return false;
        };
        let Some(size) = self
            .client
            .renderer
            .0
            .as_ref()
            .map(|r| [r.config.width, r.config.height])
        else {
            return false;
        };
        let (ox, oy) = self.inventory_origin_in(lp, self.gui_frame_for(size).size());
        let local = (self.client.cursor.0 - ox, self.client.cursor.1 - oy);
        if kind == Kind::Merchant && !right && self.merchant_click(lp, local) {
            return true;
        }
        if kind == Kind::Loom && !right && self.loom_click(lp, local) {
            return true;
        }
        if kind == Kind::Beacon && !right && self.beacon_click(lp, local) {
            return true;
        }
        if kind == Kind::Enchanting && !right {
            for i in 0..3 {
                let (x, y, w, h) = enchant_button(i);
                if inside(local, x, y, w, h) {
                    self.click_enchant(lp, i);
                    return true;
                }
            }
        }
        if kind == Kind::Stonecutter && self.stonecutter_click(lp, local) {
            return true;
        }
        if kind == Kind::Anvil && !right && self.anvil_name_click(lp, ox, oy) {
            return true;
        }
        false
    }

    pub(in crate::game::client_side) fn station_click(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        right: bool,
    ) -> bool {
        // A server's brewing stand: its slots are the server's.
        if lp.common.pl.station.is_none()
            && (!self.brewing_open(lp) || self.client.remote.is_some())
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
            return true;
        };
        if self.station_widget_click(lp, right) {
            return true;
        }
        if lp
            .common
            .pl
            .station
            .as_ref()
            .is_some_and(|s| s.kind == Kind::Merchant)
            && self.client.remote.is_some()
        {
            // A server's trading window: its slots are the server's.
            return false;
        }
        let gui = self.gui_frame_for(size).size();
        let shift = self.has_shift_down();
        let Some(slot) = self.slot_at_in(lp, gui, self.client.cursor.0, self.client.cursor.1)
        else {
            return true;
        };
        // Every station's clicks (and the brewing stand's) run on the
        // verified menu engine.
        let input = if shift {
            sunrise_sim::menu::Input::QuickMove
        } else {
            sunrise_sim::menu::Input::Pickup
        };
        self.click_open_inventory(lp, Some(slot), i32::from(right), input);
        true
    }
    /// Recompute after slot changes; the anvil box follows its input item.
    pub(in crate::game::client_side) fn station_after_input(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        let Some((s, ui)) = self.station_and_ui(lp) else {
            return;
        };
        if s.kind == Kind::Anvil && s.inputs[0] != ui.anvil_last {
            // AnvilScreen.slotChanged: the box follows its input item, named as vanilla's
            // client names it (the box's text goes back to a server).
            let input = s.inputs[0].clone();
            let name = input
                .as_ref()
                .map(|i| {
                    sunrise_game_data::lang::returned_to_server(|| {
                        self.common.stack_hover_name_text(i).plain()
                    })
                })
                .unwrap_or_default();
            if let Some((s, ui)) = self.station_and_ui_mut(lp) {
                ui.anvil_last = input;
                anvil::input_changed(s, ui, name);
            }
        }
        self.station_changed(lp);
    }
    /// `StonecutterScreen.mouseClicked` on its recipe grid: `clickMenuButton`
    /// with the cell's index (an empty cell's too), and the select sound when
    /// the menu took it.
    /// Beside the grid, a press on the scroller's track holds it (`scrolling`).
    pub(in crate::game::client_side) fn stonecutter_click(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        local: (f32, f32),
    ) -> bool {
        let Some((s, ui)) = self.station_and_ui_mut(lp) else {
            return false;
        };
        ui.scrolling = false;
        if s.inputs[0].is_some() && !s.stone.recipes.is_empty() {
            let start = ui.start;
            if self.stonecutter_recipe_click(lp, local, start) {
                return true;
            }
        }
        if inside(local, 119.0, 9.0, 12.0, 54.0)
            && let Some((_, ui)) = self.station_and_ui_mut(lp)
        {
            ui.scrolling = true;
            return true;
        }
        false
    }
    pub(in crate::game::client_side) fn stonecutter_recipe_click(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        local: (f32, f32),
        start: usize,
    ) -> bool {
        for index in start..start + 12 {
            let p = index - start;
            let (x, y) = (52.0 + (p % 4) as f32 * 16.0, 14.0 + (p / 4) as f32 * 18.0);
            if !inside(local, x, y, 16.0, 18.0) {
                continue;
            }
            let mut taken = false;
            let flag = &mut taken;
            self.menu_session(lp, |menu, env, _| {
                *flag = menu.button(env, index as i32);
                Some(*flag)
            });
            if taken {
                self.play_audio(lp, "minecraft:ui.stonecutter.select_recipe", None, 1.0, 1.0);
                self.remote_station_button(lp, index as i32);
                return true;
            }
        }
        false
    }
    /// `StonecutterScreen.mouseScrolled`.
    pub fn station_scroll(&mut self, lp: &mut crate::game::ClientTurn, d: f32) -> bool {
        let mut handled = if let Some(m) = lp
            .common
            .pl
            .station
            .as_mut()
            .and_then(|s| s.merchant.as_mut())
            && m.session.offers.len() > 7
        {
            let max = m.session.offers.len() - 7;
            m.scroll = ((m.scroll as f64 - f64::from(d)) as i32).clamp(0, max as i32) as usize;
            true
        } else {
            false
        };
        handled |= self.loom_scroll(lp, d);
        let Some((s, ui)) = self.station_and_ui_mut(lp) else {
            return handled;
        };
        if s.kind != Kind::Stonecutter || !s.stonecutter_scrolls() {
            return handled;
        }
        let rows = stonecutter_offscreen_rows(s.stone.recipes.len());
        let offs = ui.scroll - d / rows as f32;
        crate::game::client_side::stations_client::stonecutter_scroll_to(s, ui, offs);
        true
    }
    /// The mouse moved with a button held on a station: the loom's,
    /// stonecutter's and merchant's scrollers follow it.
    pub(in crate::game::client_side) fn station_drag(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> bool {
        let mut handled = self.loom_drag(lp);
        handled |= self.merchant_drag(lp);
        let Some(size) = self
            .client
            .renderer
            .0
            .as_ref()
            .map(|r| [r.config.width, r.config.height])
        else {
            return handled;
        };
        let (_, oy) = self.inventory_origin_in(lp, self.gui_frame_for(size).size());
        let y = self.client.cursor.1 - oy;
        // `StonecutterScreen.mouseDragged`.
        if let Some((s, ui)) = self.station_and_ui_mut(lp)
            && s.kind == Kind::Stonecutter
            && ui.scrolling
            && s.stonecutter_scrolls()
        {
            crate::game::client_side::stations_client::stonecutter_scroll_to(
                s,
                ui,
                stonecutter_drag_offs(y),
            );
            return true;
        }
        handled
    }
    /// A mouse button let go: no scroller is held any more.
    pub(in crate::game::client_side) fn station_release(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> bool {
        let mut handled = self.loom_release(lp);
        if let Some((s, ui)) = self.station_and_ui_mut(lp) {
            handled |= std::mem::take(&mut ui.scrolling);
            if let Some(m) = s.merchant.as_mut() {
                handled |= std::mem::take(&mut m.dragging);
            }
        }
        handled
    }
    /// Whether keyboard text goes to the anvil rename box.
    pub(in crate::game::client_side) fn station_typing(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> bool {
        self.client.screen == Screen::Inventory
            && lp
                .common
                .pl
                .station
                .as_ref()
                .is_some_and(|s| s.kind == Kind::Anvil && s.inputs[0].is_some())
    }
    pub(in crate::game::client_side) fn station_text(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        text: Option<&str>,
        backspace: bool,
    ) {
        // The recipe book's search box takes scripted typing too.
        if self.recipe_search_focused(lp) {
            self.recipe_text(text, backspace);
            return;
        }
        let before = lp
            .common
            .pl
            .station
            .as_ref()
            .filter(|s| s.kind == Kind::Anvil)
            .map(|s| self.common.anvil_item_name(s));
        let Some((s, ui)) = self.station_and_ui_mut(lp) else {
            return;
        };
        if backspace {
            ui.rename.delete_chars(-1);
        } else if let Some(t) = text {
            ui.rename.insert_text(t);
        }
        s.name.clone_from(&ui.rename.value);
        let after = lp
            .common
            .pl
            .station
            .as_ref()
            .filter(|s| s.kind == Kind::Anvil)
            .map(|s| self.common.anvil_item_name(s));
        if before.is_none() || after != before {
            self.station_changed(lp);
        }
        self.remote_anvil_rename(lp);
    }
    /// `AnvilScreen.keyPressed`: the rename box handles the key.
    pub(in crate::game::client_side) fn station_key(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: winit::keyboard::KeyCode,
    ) -> bool {
        let (ctrl, shift) = (self.has_control_down(), self.has_shift_down());
        let before = lp
            .common
            .pl
            .station
            .as_ref()
            .filter(|s| s.kind == Kind::Anvil)
            .map(|s| self.common.anvil_item_name(s));
        let Some((s, ui)) = self.station_and_ui_mut(lp) else {
            return false;
        };
        if !ui.rename.key(key, ctrl, shift) {
            return false;
        }
        s.name.clone_from(&ui.rename.value);
        let after = lp
            .common
            .pl
            .station
            .as_ref()
            .filter(|s| s.kind == Kind::Anvil)
            .map(|s| self.common.anvil_item_name(s));
        if before.is_none() || after != before {
            self.station_changed(lp);
        }
        self.remote_anvil_rename(lp);
        true
    }
    /// Ctrl+A/C/V/X in the anvil's rename box (an `EditBox` of 50) or the
    /// recipe book's search box.
    pub(in crate::game::client_side) fn station_shortcut(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        shortcut: sunrise_client::clipboard::EditShortcut,
    ) {
        if self.recipe_search_focused(lp) {
            self.recipe_shortcut(shortcut);
            return;
        }
        let before = lp
            .common
            .pl
            .station
            .as_ref()
            .filter(|s| s.kind == Kind::Anvil)
            .map(|s| self.common.anvil_item_name(s));
        let (Some(s), Some(ui)) = (
            lp.common.pl.station.as_mut(),
            self.client.station_ui.as_mut(),
        ) else {
            debug_assert!(
                lp.common.pl.station.is_none(),
                "open client station missing StationUi"
            );
            return;
        };
        if ui.rename.shortcut(shortcut, &mut self.client.clipboard.0) {
            s.name.clone_from(&ui.rename.value);
            let after = lp
                .common
                .pl
                .station
                .as_ref()
                .filter(|s| s.kind == Kind::Anvil)
                .map(|s| self.common.anvil_item_name(s));
            if before.is_none() || after != before {
                self.station_changed(lp);
            }
            self.remote_anvil_rename(lp);
        }
    }
    /// Directly activate the anvil rename box by its bound native action without coordinate
    /// re-hit-testing (`EditBox.onClick`).
    pub(in crate::game) fn anvil_name_press_child(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        mapped_cursor: (f32, f32),
        original_rect: [f32; 4],
    ) -> bool {
        let open = lp
            .common
            .pl
            .station
            .as_ref()
            .is_some_and(|s| s.kind == Kind::Anvil);
        if !open {
            return false;
        }
        let shift = self.has_shift_down();
        let Some(ui) = self.client.station_ui.as_mut() else {
            return false;
        };
        ui.rename.x = original_rect[0];
        ui.rename.y = original_rect[1];
        ui.rename.width = original_rect[2];
        ui.rename
            .click(&self.client.gui.atlas, mapped_cursor.0, shift, false);
        true
    }
    /// A click in the anvil's name box (`EditBox.onClick`).
    pub(in crate::game::client_side) fn anvil_name_click(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        ox: f32,
        oy: f32,
    ) -> bool {
        let open = lp
            .common
            .pl
            .station
            .as_ref()
            .is_some_and(|s| s.kind == Kind::Anvil);
        if !open {
            return false;
        }
        let (x, y, w, h) = (ox + 62.0, oy + 24.0, 103.0, 12.0);
        let (mx, my) = self.client.cursor;
        if mx < x || my < y || mx >= x + w || my >= y + h {
            return false;
        }
        let shift = self.has_shift_down();
        let Some(ui) = self.client.station_ui.as_mut() else {
            debug_assert!(false, "open client station missing StationUi");
            return false;
        };
        ui.rename.x = x;
        ui.rename.y = y;
        ui.rename.width = w;
        ui.rename.click(&self.client.gui.atlas, mx, shift, false);
        true
    }
    /// AnvilScreen's name box, drawn after the station picture.
    pub(in crate::game::client_side) fn draw_anvil_name(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        ox: f32,
        oy: f32,
        has_input: bool,
    ) {
        if lp.common.pl.station.is_none() {
            return;
        }
        let message = self.translate_with_fallback("container.repair", "Repair & Name");
        let Some(ui) = self.client.station_ui.as_mut() else {
            debug_assert!(false, "open client station missing StationUi");
            return;
        };
        let edit = &mut ui.rename;
        edit.x = ox + 62.0;
        edit.y = oy + 24.0;
        edit.width = 103.0;
        edit.height = 12.0;
        edit.bordered = false;
        edit.editable = has_input;
        edit.focused = has_input;
        edit.message = message;
        edit.text_color = u32::MAX;
        edit.max_length = anvil::NAME_CHARS;
        crate::game::client_side::screen_widgets::InventoryNativeAction::AnvilName.with_tag(|| {
            edit.draw(batch, &self.client.gui.atlas, None);
        });
    }

    // ---------------------------------------------------------------- drawing

    /// Text in the Standard Galactic alphabet (`minecraft:alt`), cut to `max` pixels.
    pub(in crate::game::client_side) fn galactic(
        &self,
        batch: &mut HudBatch,
        text: &str,
        x: f32,
        y: f32,
        max: f32,
        color: u32,
    ) {
        let atlas = &self.client.gui.atlas;
        let Some(sheet) = atlas.sprites.get("font/ascii_sga").copied() else {
            batch.text(atlas, text, x, y, color, false);
            return;
        };
        let cell = sheet.w / 16;
        let (px, py) = (
            (sheet.u0 * atlas.width as f32) as u32,
            (sheet.v0 * atlas.height as f32) as u32,
        );
        let mut cursor = x;
        for ch in text.chars() {
            let advance = if ch == ' ' {
                4.0
            } else {
                let code = ch as u32;
                if !(0x41..=0x5A).contains(&code) && !(0x61..=0x7A).contains(&code) {
                    continue;
                }
                let (col, row) = (code % 16, code / 16);
                let (cx, cy) = (px + col * cell, py + row * cell);
                let used = u32::from(atlas.galactic_widths[code as usize]);
                let advance = (used as f32 * 8.0 / cell as f32 + 0.5).floor() + 1.0;
                if cursor + advance - x > max {
                    break;
                }
                let r = sunrise_client::hud::Rect {
                    u0: cx as f32 / atlas.width as f32,
                    v0: cy as f32 / atlas.height as f32,
                    u1: (cx + cell) as f32 / atlas.width as f32,
                    v1: (cy + cell) as f32 / atlas.height as f32,
                    w: cell,
                    h: cell,
                };
                batch.rect_uv(cursor, y, 8.0, 8.0, r, color);
                advance
            };
            if cursor + advance - x > max {
                break;
            }
            cursor += advance;
        }
    }
    pub(in crate::game::client_side) fn galactic_deferred(
        &self,
        batch: &mut HudBatch,
        text: &str,
        x: f32,
        y: f32,
        max: f32,
        color: u32,
    ) {
        self.galactic(batch, text, x, y, max, color);
    }
    pub fn slot_position_any(&self, lp: &crate::game::ClientTurn, i: usize) -> Option<(f32, f32)> {
        self.station_slot_position(lp, i)
            .or_else(|| (i < 36).then(|| self.slot_position(lp, i)))
    }

    // ---------------------------------------------------------------- tooltips

    /// `ItemStack.getTooltipLines` subset: name in rarity colour, lore,
    /// potion effects, enchantments (gray, curses red), stored enchantments, trims.
    pub fn stack_tooltip(
        &self,
        lp: &mut crate::game::ClientTurn,
        stack: &ItemStack,
    ) -> Vec<(sunrise_game_data::text::Text, u32)> {
        self.stack_tooltip_lines(lp, stack, false, false)
    }
    /// The same rarity colour in the GUI batch's packed RGBA format.
    pub(in crate::game::client_side) fn rarity_color(&self, stack: &ItemStack) -> u32 {
        let c = self.stack_rarity_color(stack);
        rgba((c >> 16) as u8, (c >> 8) as u8, c as u8, 255)
    }
    /// `ItemStack.getTooltipLines`. A `nested` stack is a crossbow's
    /// projectile: `ChargedProjectiles.addProjectileTooltip` takes its details
    /// without the name, the player and the advanced flag. `creative` is
    /// `TooltipFlag.isCreative`: a creative tab's own slot.
    pub fn stack_tooltip_lines(
        &self,
        lp: &mut crate::game::ClientTurn,
        stack: &ItemStack,
        nested: bool,
        creative: bool,
    ) -> Vec<(sunrise_game_data::text::Text, u32)> {
        self.tooltip_lines(
            lp,
            stack,
            nested,
            creative,
            self.options_advanced_tooltips(),
        )
    }

    #[allow(clippy::needless_question_mark)] // TODO(#2273)
    pub(in crate::game) fn item_resource_tooltip(
        &self,
        lp: &crate::game::ClientTurn,
        stack: &ItemStack,
        advanced: bool,
        creative: bool,
    ) -> Option<Vec<mod_api::TooltipElement>> {
        self.items().get(&stack.item)?;
        Some(
            self.tooltip_lines(lp, stack, false, creative, advanced)
                .into_iter()
                .map(|(text, color)| {
                    text.try_into_api()
                        .map(|text| mod_api::TooltipElement::Text(text, color))
                })
                .collect::<Result<Vec<_>, _>>()
                .ok()?,
        )
    }

    pub(in crate::game::client_side) fn tooltip_lines(
        &self,
        lp: &crate::game::ClientTurn,
        stack: &ItemStack,
        nested: bool,
        creative: bool,
        advanced: bool,
    ) -> Vec<(sunrise_game_data::text::Text, u32)> {
        // A listener, part or appender may ask for another tooltip on the same client thread.
        let guard = if IN_TOOLTIP_BUILD.replace(true) {
            None
        } else {
            Some(TooltipBuildGuard)
        };
        self.build_stack_tooltip_lines(lp, stack, nested, creative, advanced, guard.is_some())
    }

    pub(in crate::game::client_side) fn build_stack_tooltip_lines(
        &self,
        lp: &crate::game::ClientTurn,
        stack: &ItemStack,
        nested: bool,
        creative: bool,
        advanced: bool,
        mod_callbacks: bool,
    ) -> Vec<(sunrise_game_data::text::Text, u32)> {
        use sunrise_client::item_tooltip::{
            self, EnchantmentComponent, PaintingTooltip, TooltipHolders,
        };
        let holders = TooltipHolders::Definitions(self.active_enchantment_definitions());
        let color = self.rarity_color(stack);
        let advanced = !nested && advanced;
        let item_info = self.items().get(&stack.item);
        let display = sunrise_client::item_tooltip::tooltip_display(stack, item_info);
        let mut lines = Vec::new();
        // `getTooltipLines`' own branch: a tooltip the stack doesn't hide.
        let shown = !nested && display.name_visible(creative);
        if shown {
            let name = self.styled_stack_name(stack);
            lines.push((name, color));
        }
        let translate = |k: &str| self.common.pack.names.display_get(k);
        let push = |lines: &mut Vec<(sunrise_game_data::text::Text, u32)>, s: String, c: u32| {
            lines.push((sunrise_game_data::text::Text::legacy(&s), c));
        };
        let gray = rgba(170, 170, 170, 255);
        // SmithingTemplateItem.appendHoverText: `Item.appendHoverText` comes
        // before the components.
        for (text, c) in sunrise_client::item_tooltip::smithing_template_lines(stack, &translate) {
            push(&mut lines, text, c);
        }
        // DiscFragmentItem.appendHoverText.
        if let Some(text) = sunrise_client::item_tooltip::disc_fragment_line(stack, &translate) {
            push(&mut lines, text, gray);
        }
        lines.extend(
            item_tooltip::painting_lines(
                stack,
                item_info,
                &display,
                creative,
                |id| {
                    let v = world_paintings!(self).get(id)?;
                    Some(PaintingTooltip {
                        title: v.title.as_ref(),
                        author: v.author.as_ref(),
                        size: [v.width, v.height],
                    })
                },
                &sunrise_game_data::text::Text::translate,
            )
            .into_iter()
            .map(|text| (text, u32::MAX)),
        );
        let context = mod_api::TooltipAppendContext {
            player: self.own_uuid(lp),
            player_entity_id: self.own_entity_id(lp),
            tick_rate: if self.native_client_level().is_some() {
                self.common.clock.rate()
            } else {
                20.0
            },
            advanced,
            creative,
            nested,
        };
        // A mod item's own `Item.appendHoverText`, its parts' lines, before the components; a
        // tooltip the stack hides, and a crossbow's projectile, stay without them.
        if mod_callbacks && !nested && !lines.is_empty() {
            let mut own = Vec::new();
            self.native_tooltip(lp, stack, &context, &mut own);
            lines.extend(own);
        }
        // The component details, marked for the placements of the registered appenders.
        let appenders = if mod_callbacks {
            mod_api::__private::tooltip_appenders()
        } else {
            &[]
        };
        let mut details = sunrise_client::item_tooltip::DetailMarks::new(!appenders.is_empty());
        details.start("minecraft:tropical_fish/pattern", lines.len());
        // TropicalFish.Pattern.addToTooltip.
        for text in sunrise_client::item_tooltip::tropical_fish_lines(stack, item_info, &display) {
            lines.push((text, gray));
        }
        details.start("minecraft:instrument", lines.len());
        // InstrumentComponent.addToTooltip.
        if let Some(text) = item_tooltip::instrument_line(
            stack,
            item_info,
            &display,
            Some(|id: &str| {
                let key = format!("instrument.{}", id.replacen(':', ".", 1));
                Some(translate(&key).unwrap_or(key))
            }),
        ) {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:map_id", lines.len());
        // MapId.addToTooltip: the saved data's lock and scale, when it is known.
        let map = stack
            .data()
            .and_then(|d| d.map_id)
            .and_then(|id| self.common.maps.data.get(&id))
            .map(|m| (m.locked, m.scale));
        for text in
            sunrise_client::item_tooltip::map_id_lines(stack, &display, advanced, map, &translate)
        {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:bees", lines.len());
        // Bees.addToTooltip.
        if let Some(text) =
            sunrise_client::item_tooltip::bees_line(stack, item_info, &display, &translate)
        {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:container_loot", lines.len());
        details.start("minecraft:container", lines.len());
        // ItemContainerContents.addToTooltip.
        if display.shows("minecraft:container") {
            for text in sunrise_client::item_tooltip::container_lines(
                stack,
                &|s| self.common.stack_hover_name(s),
                &translate,
            ) {
                push(&mut lines, text, u32::MAX);
            }
        }
        details.start("minecraft:banner_patterns", lines.len());
        // BannerPatternLayers.addToTooltip: up to six layer names.
        if display.shows("minecraft:banner_patterns") {
            for layer in sunrise_sim::banner::tooltip_layers(stack).iter().take(6) {
                let key = self.stations().banners.layer_key(layer);
                push(
                    &mut lines,
                    self.translate_with_fallback(&key, &key),
                    rgba(170, 170, 170, 255),
                );
            }
        }
        details.start("minecraft:pot_decorations", lines.len());
        details.start("minecraft:written_book_content", lines.len());
        // WrittenBookContent.addToTooltip.
        for text in sunrise_client::item_tooltip::written_book_lines(stack, &display, &translate) {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:charged_projectiles", lines.len());
        // ChargedProjectiles.addToTooltip: each run of equal projectiles, then
        // the projectile's own details indented under it.
        if display.shows("minecraft:charged_projectiles") {
            let charged = stack.data().map_or(&[][..], |d| &d.charged[..]);
            for run in charged.chunk_by(|a, b| a.same_item_same_components(b)) {
                let projectile = &run[0];
                let line = if run.len() == 1 {
                    sunrise_game_data::text::format_translation(
                        &self.translate_with_fallback(
                            "item.minecraft.crossbow.projectile.single",
                            "Projectile: %s",
                        ),
                        &[self.stack_display_name(projectile)],
                    )
                } else {
                    sunrise_game_data::text::format_translation(
                        &self.translate_with_fallback(
                            "item.minecraft.crossbow.projectile.multiple",
                            "Projectile: %s x %s",
                        ),
                        &[
                            sunrise_game_data::text::Text::literal(run.len().to_string()),
                            self.common.stack_hover_name_text(projectile),
                        ],
                    )
                };
                lines.push((line, u32::MAX));
                for (text, c) in self.build_stack_tooltip_lines(
                    lp,
                    projectile,
                    true,
                    false,
                    false,
                    mod_callbacks,
                ) {
                    // `literal("  ").append(line).withStyle(GRAY)`: the line's
                    // own colours win over the gray.
                    let rgb = if c == u32::MAX {
                        sunrise_game_data::text::GRAY
                    } else {
                        rgb_of(c)
                    };
                    let indented = sunrise_game_data::text::Text::literal("  ")
                        .append(text)
                        .with_color(rgb);
                    lines.push((indented, u32::MAX));
                }
            }
        }
        // Fireworks and FireworkExplosion.addToTooltip.
        let (fireworks, explosion) =
            sunrise_client::item_tooltip::firework_component_lines(stack, item_info, &translate);
        details.start("minecraft:fireworks", lines.len());
        for text in fireworks {
            push(&mut lines, text, rgba(170, 170, 170, 255));
        }
        details.start("minecraft:firework_explosion", lines.len());
        for text in explosion {
            push(&mut lines, text, rgba(170, 170, 170, 255));
        }
        details.start("minecraft:potion_contents", lines.len());
        if display.shows("minecraft:potion_contents")
            && (stack.item.ends_with("potion") || &*stack.item == "minecraft:tipped_arrow")
        {
            let scale = match &*stack.item {
                "minecraft:lingering_potion" => 0.25,
                "minecraft:tipped_arrow" => 0.125,
                _ => 1.0,
            };
            // PotionContents.getPotionDescription: the effect names are
            // translatable, read in the selected language like every other line.
            for (text, cat) in brewing::tooltip(stack, scale, &translate) {
                let c = match cat {
                    brewing::Category::Beneficial => rgba(85, 85, 255, 255),
                    brewing::Category::Harmful => rgba(255, 85, 85, 255),
                    brewing::Category::Neutral => rgba(170, 170, 170, 255),
                };
                push(&mut lines, text, c);
            }
            // The attribute modifiers of the effects (`When Applied:`).
            for (text, c) in sunrise_client::item_tooltip::potion_modifier_lines(stack, &translate)
            {
                push(&mut lines, text, c);
            }
        }
        details.start("minecraft:jukebox_playable", lines.len());
        // JukeboxPlayable.addToTooltip.
        if let Some(text) =
            sunrise_client::item_tooltip::jukebox_line(stack, item_info, &display, &translate)
        {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:trim", lines.len());
        if display.shows("minecraft:trim")
            && let Some((material, pattern)) = stack
                .component_data(item_info, "minecraft:trim")
                .and_then(|d| d.trim.as_ref())
                .and_then(sunrise_items::item_data::trim::named)
        {
            push(
                &mut lines,
                translate("item.minecraft.smithing_template.upgrade")
                    .unwrap_or_else(|| "Upgrade:".to_owned()),
                rgba(170, 170, 170, 255),
            );
            let short = |s: &str| s.trim_start_matches("minecraft:").to_owned();
            let p = translate(&format!("trim_pattern.minecraft.{}", short(pattern)))
                .unwrap_or_else(|| short(pattern));
            let m = translate(&format!("trim_material.minecraft.{}", short(material)))
                .unwrap_or_else(|| short(material));
            push(&mut lines, format!(" {p}"), rgba(170, 170, 170, 255));
            push(&mut lines, format!(" {m}"), rgba(170, 170, 170, 255));
        }
        for component in [EnchantmentComponent::Stored, EnchantmentComponent::Applied] {
            details.start(component.id(), lines.len());
            for (text, curse) in
                item_tooltip::enchantment_lines(stack, &display, component, holders, &translate)
            {
                push(
                    &mut lines,
                    text,
                    if curse { rgba(255, 85, 85, 255) } else { gray },
                );
            }
        }
        details.start("minecraft:dyed_color", lines.len());
        // DyedItemColor.addToTooltip.
        if let Some((text, italic)) = sunrise_client::item_tooltip::dyed_line(
            stack, item_info, &display, advanced, &translate,
        ) {
            let text = sunrise_game_data::text::Text::legacy(&text);
            lines.push((if italic { text.italic() } else { text }, gray));
        }
        details.start("minecraft:profile", lines.len());
        details.start("minecraft:lore", lines.len());
        // ItemLore.addToTooltip: after the enchantments, before the attributes
        // (ItemStack.addDetailsToTooltip).
        if display.shows("minecraft:lore") {
            for text in sunrise_client::item_tooltip::lore_texts(stack, item_info) {
                lines.push((text, u32::MAX));
            }
        }
        details.start("minecraft:sulfur_cube_content", lines.len());
        details.start("minecraft:attribute_modifiers", lines.len());
        let attributes_shown = display.shows("minecraft:attribute_modifiers");
        let (modifier_lines, added) = self.stack_attribute_tooltip(
            lp,
            stack,
            attributes_shown,
            nested,
            advanced,
            creative,
            mod_callbacks && display.name_visible(creative),
        );
        for (text, c) in modifier_lines {
            push(&mut lines, text, c);
        }
        lines.extend(added);
        details.start("minecraft:intangible_projectile", lines.len());
        details.start("minecraft:unbreakable", lines.len());
        // ItemStack.UNBREAKABLE_TOOLTIP.
        if let Some(text) =
            sunrise_client::item_tooltip::unbreakable_line(stack, item_info, &display, &translate)
        {
            push(&mut lines, text, rgba(85, 85, 255, 255));
        }
        details.start("minecraft:sign_text_front", lines.len());
        details.start("minecraft:sign_text_back", lines.len());
        details.start("minecraft:ominous_bottle_amplifier", lines.len());
        // OminousBottleAmplifier.addToTooltip.
        if let Some((text, c)) =
            sunrise_client::item_tooltip::ominous_bottle_line(stack, &display, &translate)
        {
            push(&mut lines, text, c);
        }
        details.start("minecraft:suspicious_stew_effects", lines.len());
        // SuspiciousStewEffects.addToTooltip: the creative flag, which vanilla
        // sets for the creative screen's own slots, as `name_visible` above.
        for (text, c) in
            sunrise_client::item_tooltip::stew_lines(stack, creative, &display, &translate)
        {
            push(&mut lines, text, c);
        }
        details.start("minecraft:block_state", lines.len());
        // BlockItemStateProperties.addToTooltip.
        if let Some(text) =
            sunrise_client::item_tooltip::honey_line(stack, item_info, &display, &translate)
        {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:entity_data", lines.len());
        // TypedEntityData.addToTooltip: a type disallowed in Peaceful.
        let entity_data = block_entity_item::item_entity_data(stack, self.items());
        if let Some(text) = sunrise_client::item_tooltip::spawn_egg_peaceful_line(
            entity_data.as_ref().map(|data| data.kind.as_str()),
            self.common.ui.difficulty == 0,
            &display,
            &|id| {
                self.common
                    .res
                    .mob_types()
                    .get(id)
                    .is_none_or(|t| t.allowed_in_peaceful())
            },
            &translate,
        ) {
            push(&mut lines, text, rgba(255, 85, 85, 255));
        }
        details.start("minecraft:block_entity_data", lines.len());
        // Spawner.appendHoverText: what a spawner or trial spawner item spawns.
        if display.shows("minecraft:block_entity_data")
            && matches!(
                &*stack.item,
                "minecraft:spawner" | "minecraft:trial_spawner"
            )
        {
            let gray = rgba(170, 170, 170, 255);
            match block_entity_item::spawner_entity(stack) {
                Some(id) => {
                    let key = format!("entity.{}", id.replacen(':', ".", 1));
                    push(&mut lines, self.translate_with_fallback(&key, &id), gray);
                }
                None => {
                    push(&mut lines, String::new(), u32::MAX);
                    let desc1 = self.translate_with_fallback(
                        "block.minecraft.spawner.desc1",
                        "Interact with Spawn Egg:",
                    );
                    push(&mut lines, desc1, gray);
                    let desc2 = self
                        .translate_with_fallback("block.minecraft.spawner.desc2", "Sets Mob Type");
                    push(&mut lines, format!(" {desc2}"), rgba(85, 85, 255, 255));
                }
            }
        }
        // AdventureModePredicate.addToTooltip under its header, for
        // can_break and then can_place_on. A block tag's blocks are listed by
        // id, as this side keeps tags unordered.
        for component in ["minecraft:can_break", "minecraft:can_place_on"] {
            details.start(component, lines.len());
            for (text, c) in sunrise_client::item_tooltip::adventure_lines(
                stack,
                item_info,
                component,
                &display,
                &|tag| {
                    let mut blocks: Vec<String> = self
                        .items()
                        .block_tags
                        .get(tag)
                        .map(|s| s.iter().cloned().collect())
                        .unwrap_or_default();
                    blocks.sort();
                    blocks
                },
                &translate,
            ) {
                push(&mut lines, text, c);
            }
        }
        details.start("minecraft:damage", lines.len());
        if display.shows("minecraft:damage")
            && let Some(info) = item_info
            && info.max_damage > 0
            && stack.damage > 0
            && advanced
        {
            // `item.durability`, in the selected language.
            lines.push((
                sunrise_game_data::text::Text::translate(
                    "item.durability",
                    &[
                        sunrise_game_data::text::Text::literal(
                            info.max_damage.saturating_sub(stack.damage).to_string(),
                        ),
                        sunrise_game_data::text::Text::literal(info.max_damage.to_string()),
                    ],
                ),
                u32::MAX,
            ));
        }
        details.end(lines.len());
        // ItemStack.addDetailsToTooltipTail: with advanced tooltips the item id
        // and how many components the stack has.
        if advanced {
            let dark_gray = rgba(85, 85, 85, 255);
            push(&mut lines, stack.item.to_string(), dark_gray);
            let count = sunrise_client::item_tooltip::component_count(stack, item_info);
            if count > 0 {
                let text = self.translate_with_fallback("item.components", "%s component(s)");
                push(
                    &mut lines,
                    text.replacen("%s", &count.to_string(), 1),
                    dark_gray,
                );
            }
        }
        // ItemStack.OP_NBT_WARNING: `BlockItem` and `SpawnEggItem`
        // `.shouldPrintOpWarning` for a player with game master permission;
        // a nested projectile has no player. The first line is bold.
        if !nested
            && self.common.ui.registries.permission >= 2
            && (item_info.is_some_and(|i| i.block.is_some())
                && block_entity_item::op_warning(stack)
                || stack.item.ends_with("_spawn_egg")
                    && entity_data.is_some_and(|data| data.op_only()))
        {
            for (i, (key, fallback)) in [
                ("item.op_warning.line1", "Warning:"),
                (
                    "item.op_warning.line2",
                    "Use of this item might lead to command execution.",
                ),
                (
                    "item.op_warning.line3",
                    "Do not use unless you know the exact contents!",
                ),
            ]
            .into_iter()
            .enumerate()
            {
                let text = sunrise_game_data::text::Text::legacy(
                    &self.translate_with_fallback(key, fallback),
                );
                lines.push((
                    if i == 0 { text.bold() } else { text },
                    rgba(255, 85, 85, 255),
                ));
            }
        }
        // ItemTooltipHandler: each registered appender's lines, in the sorted order.
        if !appenders.is_empty() {
            sunrise_client::item_tooltip::add_appender_lines(
                &mut lines,
                &details,
                stack,
                item_info,
                |appender, stack, out| {
                    if let Ok(stack) = stack.try_into_api() {
                        let mut added = Vec::new();
                        appender.append(
                            &crate::game::client_side::ClientAtRef { g: self, lp: &*lp },
                            &stack,
                            &context,
                            &mut added,
                        );
                        out.extend(added.into_iter().map(|(text, color)| {
                            (sunrise_sim::api_text::to_engine_inprocess(&text), color)
                        }));
                    }
                },
                appenders
                    .iter()
                    .map(|p| (p.component(), p.slot(), p.enabled(), p.appender())),
            );
        }
        // ItemTooltipEvent, once the tooltip vanilla shows is complete.
        if mod_callbacks
            && shown
            && mod_api::__private::listened(mod_api::HookId::ItemTooltip)
            && let Ok(metadata) =
                sunrise_gameplay_common::game::api_values::stack_read_metadata(stack)
        {
            let project = |metadata| {
                sunrise_gameplay_common::game::api_values::project_stack(stack, metadata).ok()
            };
            let mut access = EngineTooltipLines(&mut lines);
            self.native_item_tooltip(
                lp,
                mod_api::__private::ItemTooltipCall {
                    player: self.own_uuid(lp),
                    player_entity_id: self.own_entity_id(lp),
                    stack: mod_api::ItemStackView::resident(metadata, &project),
                    display: &display,
                    advanced,
                    creative,
                    lines: mod_api::TooltipLines::new(&mut access),
                },
            );
        }
        lines
    }
    /// Menu state for the control socket.
    pub fn station_info(&self, lp: &crate::game::ClientTurn) -> serde_json::Value {
        let Some(s) = lp.common.pl.station.as_ref() else {
            return match self.common.container_kind(&lp.common) {
                Some(BlockEntity::Brewing(b)) => {
                    serde_json::json!({ "brew_time": b.brew_time, "fuel": b.fuel })
                }
                _ => serde_json::Value::Null,
            };
        };
        let recipes = &self.station_recipes().stonecutting;
        serde_json::json!({
            "costs": s.offers.costs,
            "clues": s.offers.clues.iter().map(|c| c.as_ref().map(|(e, l)| format!("{e} {l}"))).collect::<Vec<_>>(),
            "bookcases": s.bookcases,
            "anvil_cost": s.anvil.cost,
            "result": s.result.as_ref().map(|r| format!("{} x{}", r.item, r.count)),
            "recipes": s.stone.recipes.iter().map(|&i| &recipes[i].id).collect::<Vec<_>>(),
            "recipe_results": s.stone.recipes.iter().map(|&i| recipes[i].result.item.as_ref()).collect::<Vec<_>>(),
            "selected": s.selected,
        })
    }
    /// Options.advancedItemTooltips (F3+H).
    pub fn options_advanced_tooltips(&self) -> bool {
        self.client.settings.file.bool("advancedItemTooltips")
    }
    /// `TooltipRenderUtil`: dark box with the purple border, first line spaced.
    pub fn draw_tooltip_lines<T: Clone + Into<sunrise_game_data::text::Text>>(
        &self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        lines: &[(T, u32)],
        x: f32,
        y: f32,
    ) -> Option<[f32; 4]> {
        self.draw_tooltip_lines_positioned(
            lp,
            batch,
            lines,
            tooltip::quantize_tooltip_anchor((x, y)),
            &mod_api::DefaultTooltipPositioner,
        )
    }

    pub fn draw_tooltip_lines_positioned<T: Clone + Into<sunrise_game_data::text::Text>>(
        &self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        lines: &[(T, u32)],
        anchor: [i32; 2],
        positioner: &dyn mod_api::ClientTooltipPositioner,
    ) -> Option<[f32; 4]> {
        let mut components: Vec<tooltip::PreparedTooltipItem> = Self::resolved(lines)
            .into_iter()
            .map(|(text, color)| tooltip::PreparedTooltipItem::Text { text, color })
            .collect();
        self.draw_prepared_tooltip(lp, batch, None, &mut components, anchor, positioner, true)
    }
    /// A tooltip's lines with their legacy codes resolved and their colours.
    pub(in crate::game::client_side) fn resolved<T: Clone + Into<sunrise_game_data::text::Text>>(
        lines: &[(T, u32)],
    ) -> Vec<(sunrise_game_data::text::Text, u32)> {
        lines
            .iter()
            .map(|(text, color)| {
                let text: sunrise_game_data::text::Text = text.clone().into();
                (text.resolve_legacy(), *color)
            })
            .collect()
    }
    /// The box around a tooltip's contents at `x`, `y`, `w` × `h`: solid fills, or the
    /// background and frame sprites of the tooltip style a mod names.
    pub fn tooltip_box(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
        stack: Option<&ItemStack>,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    ) {
        let (mut background, mut border_top, mut border_bottom) =
            (0xf0100010, 0x505000ff, 0x5028007f);
        // `itemStack.get(DataComponents.TOOLTIP_STYLE)`, the style the hook starts from: the
        // stack's own, or the item's default.
        let mut texture = stack
            .and_then(|s| {
                sunrise_sim::save::text(
                    s.component(self.items().get(&s.item), "minecraft:tooltip_style"),
                )
            })
            .and_then(|style| mod_api::Identifier::parse(&style).ok());
        self.native_render_tooltip_texture(
            lp,
            stack,
            &mut texture,
            &mut background,
            &mut border_top,
            &mut border_bottom,
        );
        if let Some(style) = &texture {
            let [background, frame] =
                sunrise_client::ui::tooltip_style_sprites(style.namespace(), style.path());
            let sprites = [background.as_str(), frame.as_str()];
            if sunrise_client::ui::tooltip_sprites(
                batch,
                &self.client.gui.atlas,
                sprites,
                [x, y, w, h],
            ) {
                return;
            }
        }
        let atlas = &self.client.gui.atlas;
        // Java draws the default colours through the `tooltip/background` and `tooltip/frame` sprites.
        let colors = [background, border_top, border_bottom];
        if texture.is_none()
            && colors == sunrise_client::ui::DEFAULT_TOOLTIP_ARGB
            && sunrise_client::ui::tooltip_sprites(
                batch,
                atlas,
                ["tooltip/background", "tooltip/frame"],
                [x, y, w, h],
            )
        {
            return;
        }
        sunrise_client::ui::tooltip_fills_argb(batch, atlas, [x, y, w, h], colors);
    }
    /// `ClientBundleTooltip.extractSelectedItemTooltip`: the selected item's
    /// name in a box of its own, centred over the grid (less 12) and 15 above
    /// the component, placed by `DefaultTooltipPositioner` (+12, -12, kept on
    /// screen). `x`, `y` and `w` are the component's.
    pub(in crate::game::client_side) fn draw_bundle_selected_name(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
        layout: &sunrise_items::bundle::TooltipLayout,
        x: f32,
        y: f32,
        w: f32,
        default_font: &str,
    ) {
        let Some((_, stack)) = layout.selected.and_then(|i| layout.slots.get(i)) else {
            return;
        };
        let name = self.styled_stack_name(stack);
        let lines = Self::resolved(&[(name, self.rarity_color(stack))]);
        let atlas = &self.client.gui.atlas;
        let tw = atlas.font.width_text_with_font(&lines[0].0, default_font);
        let center = x + (w / 2.0).floor() - 12.0;
        let (px, py) = tooltip_position(
            (center - (tw / 2.0).floor(), y - 15.0),
            (batch.width, batch.height),
            (tw, 8.0),
        );
        self.tooltip_box(lp, batch, Some(stack), px, py, tw, 8.0);
        batch.text_styled_with_font(atlas, &lines[0].0, [px, py], lines[0].1, true, default_font);
    }
    /// `ClientBundleTooltip.extractImage`: the slots, the count past them and
    /// the progress bar.
    pub(in crate::game::client_side) fn draw_bundle_tooltip(
        &self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        layout: &sunrise_items::bundle::TooltipLayout,
        default_font: &str,
    ) {
        for (i, (at, stack)) in layout.slots.iter().enumerate() {
            let selected = layout.selected == Some(i);
            let sprite = |name: &str| format!("container/bundle/{name}");
            sunrise_client::ui::nine_slice(
                batch,
                &self.client.gui.atlas,
                &sprite(if selected {
                    "slot_highlight_back"
                } else {
                    "slot_background"
                }),
                at[0],
                at[1],
                24.0,
                24.0,
                u32::MAX,
            );
            let [x, y] = *at;
            self.draw_item(lp, batch, stack, x + 4.0, y + 4.0);
            if selected {
                sunrise_client::ui::nine_slice(
                    batch,
                    &self.client.gui.atlas,
                    &sprite("slot_highlight_front"),
                    x,
                    y,
                    24.0,
                    24.0,
                    u32::MAX,
                );
            }
        }
        let atlas = &self.client.gui.atlas;
        if let Some((at, hidden)) = layout.overflow {
            let label = sunrise_game_data::text::Text::literal(format!("+{hidden}"));
            let w = atlas.font.width_text_with_font(&label, default_font);
            batch.text_styled_with_font(
                atlas,
                &label,
                [at[0] + 12.0 - (w / 2.0).floor(), at[1] + 10.0],
                u32::MAX,
                true,
                default_font,
            );
        }
        if let Some((at, description)) = layout
            .empty_description
            .zip(Some("item.minecraft.bundle.empty.description"))
        {
            let text = sunrise_game_data::text::Text::translate(description, &[]);
            let mut ty = at[1];
            for line in atlas
                .font
                .split_formatted_with_font(&text, layout.width, default_font)
            {
                batch.text_styled_with_font(
                    atlas,
                    &line,
                    [at[0], ty],
                    0xFFAA_AAAA,
                    false,
                    default_font,
                );
                ty += 9.0;
            }
        }
        let [bx, by] = layout.bar;
        let fill_sprite = if layout.full {
            "container/bundle/bundle_progressbar_full"
        } else {
            "container/bundle/bundle_progressbar_fill"
        };
        sunrise_client::ui::nine_slice(
            batch,
            atlas,
            fill_sprite,
            bx + 1.0,
            by,
            layout.fill,
            13.0,
            u32::MAX,
        );
        sunrise_client::ui::nine_slice(
            batch,
            atlas,
            "container/bundle/bundle_progressbar_border",
            bx,
            by,
            96.0,
            13.0,
            u32::MAX,
        );
        if let Some(key) = layout.label {
            let label = sunrise_game_data::text::Text::translate(key, &[]);
            let w = atlas.font.width_text_with_font(&label, default_font);
            batch.text_styled_with_font(
                atlas,
                &label,
                [bx + 48.0 - (w / 2.0).floor(), by + 3.0],
                u32::MAX,
                true,
                default_font,
            );
        }
    }
    /// `AbstractContainerScreen.showTooltipWithItemInHand`: a hovered stack's
    /// tooltip shows while a stack is carried only when its prepared tooltip
    /// component says so, as a bundle's contents do (`ClientBundleTooltip`).
    pub fn tooltip_with_carried(&self, lp: &crate::game::ClientTurn, stack: &ItemStack) -> bool {
        if lp.common.pl.carried.is_none() {
            return true;
        }
        self.tooltip_image_shows_with_carried(lp, stack)
    }
    /// Hovered-slot tooltip on the plain inventory, crafting and container screens.
    #[sunrise_mod_api_macros::replaceable]
    pub fn draw_slot_tooltip(&mut self, lp: &mut crate::game::ClientTurn, batch: &mut HudBatch) {
        // An item dragged off the item panel covers the slot under it.
        if self.mod_browser_dragging() {
            return;
        }
        let Some(slot) = self.slot_at(lp, batch, self.client.cursor.0, self.client.cursor.1) else {
            return;
        };
        // The recipe book's tooltip is drawn after the slot's own, so a ghost wins.
        if let Some(ghost) = self.ghost_stack(lp, slot) {
            self.draw_stack_tooltip(
                lp,
                batch,
                &ghost,
                self.client.cursor.0,
                self.client.cursor.1,
            );
            return;
        }
        let stack = self.slot_view(lp, slot);
        if lp.common.pl.carried.is_some()
            && !stack
                .as_ref()
                .is_some_and(|s| self.tooltip_with_carried(lp, s))
        {
            return;
        }
        if let Some(stack) = stack {
            let mut lines = self.stack_tooltip_lines(lp, &stack, false, false);
            self.native_screen_tooltip_lines(lp, batch, Some(slot), &mut lines);
            if lines.is_empty()
                && !sunrise_client::item_tooltip::tooltip_display(
                    &stack,
                    self.items().get(&stack.item),
                )
                .name_visible(false)
            {
                return;
            }
            self.draw_stack_tooltip_lines(
                lp,
                batch,
                &stack,
                lines,
                self.client.cursor.0,
                self.client.cursor.1,
            );
        } else if let Some(text) = self.crafter_tooltip(lp, slot) {
            self.draw_tooltip_lines(
                lp,
                batch,
                &[(sunrise_game_data::text::Text::literal(text), u32::MAX)],
                self.client.cursor.0,
                self.client.cursor.1,
            );
        }
    }

    // ---------------------------------------------------------------- brewing stand
}

#[cfg(feature = "client")]
#[cfg(test)]
pub(in crate::game) mod tests {
    #[cfg(any())]
    #[test]
    #[ignore = "daily"]
    fn spawn_egg_tooltip_warns_for_the_mod_type_in_peaceful() {
        use crate::game::{commands::peaceful_tests, execution_role::ExecutionRole};
        use sunrise_client::hud::rgba;

        peaceful_tests::with_types_client(ExecutionRole::Client, |game| {
            let egg = peaceful_tests::trader_egg();
            let message = game
                .pack
                .names
                .display_get("item.spawn_egg.peaceful")
                .unwrap_or_else(|| "item.spawn_egg.peaceful".into());
            let warns = |game: &crate::game::ClientGame<'_>| {
                game.stack_tooltip_lines(&egg, false, false)
                    .iter()
                    .any(|(text, color)| {
                        text.plain() == message && *color == rgba(255, 85, 85, 255)
                    })
            };
            assert!(warns(game));
            game.ui.difficulty = 2;
            assert!(!warns(game));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn anvil_subscriber_probe_and_answer_cache() {
        use mod_api::{self, AnvilUpdateEvent, Flow, HookId, Hooks, HostSide, ModEntry};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        struct DefaultMod;
        #[mod_api::__subscriptions]
        impl Hooks for DefaultMod {}
        struct Listener(Arc<AtomicUsize>);
        #[mod_api::__subscriptions]
        impl Hooks for Listener {
            fn anvil_update(&self, _: HostSide<'_>, event: &mut AnvilUpdateEvent<'_>) -> Flow {
                self.0.fetch_add(1, Ordering::Relaxed);
                event.edits.xp_cost = -7;
                Flow::Continue
            }
        }
        let defaults = vec![ModEntry::new("default", Box::new(DefaultMod))].into();
        mod_platform::testing::with_mods(defaults, || {
            super::super::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    let mut station = super::Station::new(super::Kind::Anvil, [0; 3]);
                    station.inputs[0] = Some(super::ItemStack::new("minecraft:iron_sword", 1));
                    station.anvil.cost = 5;
                    assert!(!mod_api::__private::listened(HookId::AnvilUpdate));
                    game.update_anvil_answer(lp, &mut station, "first");
                    assert_eq!(station.anvil.cost, 5);
                    game.update_anvil_answer(lp, &mut station, "second");
                    assert_eq!(station.anvil.cost, 5);
                })
            });
        });
        let calls = Arc::new(AtomicUsize::new(0));
        let mods = vec![ModEntry::new("listener", Box::new(Listener(calls.clone())))].into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    let mut station = super::Station::new(super::Kind::Anvil, [0; 3]);
                    station.inputs[0] = Some(super::ItemStack::new("minecraft:iron_sword", 1));
                    station.anvil.cost = 5;
                    game.update_anvil_answer(lp, &mut station, "first");
                    assert_eq!(station.anvil.cost, 0, "negative xp_cost clamps to zero");
                    station.anvil.cost = 1;
                    game.update_anvil_answer(lp, &mut station, "first");
                    assert_eq!(station.anvil.cost, 0);
                    game.update_anvil_answer(lp, &mut station, "second");
                    assert_eq!(station.anvil.cost, 0);
                    assert_eq!(calls.load(Ordering::Relaxed), 3);
                    assert!(mod_api::__private::listened(HookId::AnvilUpdate));

                    // Editing the rename box without changing the effective anvil_item_name
                    // does not fire anvil_update (matching vanilla AnvilMenu.setItemName).
                    let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, client, "AnvilTest").unwrap();
                    let display = game.pack.names.display_item("minecraft:iron_sword");
                    game.open_station_client(lp, station);
                    let (s, ui) = game.station_and_ui_mut(lp).unwrap();
                    super::anvil::input_changed(s, ui, display);
                    let before = calls.load(Ordering::Relaxed);
                    game.station_text(lp, None, false);
                    assert_eq!(calls.load(Ordering::Relaxed), before);
                    assert!(game.station_key(lp, winit::keyboard::KeyCode::ArrowLeft));
                    assert_eq!(calls.load(Ordering::Relaxed), before);
                    game.station_text(lp, Some("x"), false);
                    assert_eq!(calls.load(Ordering::Relaxed), before + 1);
                    game.station_text(lp, None, true);
                    assert_eq!(calls.load(Ordering::Relaxed), before + 2);
                })
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn anvil_update_fires_at_each_create_result_in_multi_slot_drag() {
        use super::{ItemStack, Kind, Station};
        use mod_api::{
            AnvilUpdateEvent, Flow, Hooks, HostSide, ItemStack as ApiStack, ModEntry, StackResult,
        };
        use std::sync::{Arc, Mutex};
        use sunrise_sim::menu::Input;

        struct DragListener(Arc<Mutex<Vec<(u32, Option<u32>)>>>);
        #[mod_api::__subscriptions]
        impl Hooks for DragListener {
            fn anvil_update(&self, _: HostSide<'_>, event: &mut AnvilUpdateEvent<'_>) -> Flow {
                self.0.lock().unwrap().push((
                    event.inputs.left.count(),
                    event.inputs.right.map(ApiStack::count),
                ));
                if event.inputs.right.is_some() {
                    let dirt = mod_api::__private::item_key("minecraft:dirt").unwrap();
                    event.edits.output = StackResult::Set(Some(ApiStack::of(dirt)));
                    event.edits.xp_cost = 3;
                }
                Flow::Continue
            }
        }

        let observed = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new(
            "drag-listener",
            Box::new(DragListener(observed.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, client, "AnvilDrag").unwrap();
                    game.client
                        .remote
                        .as_mut()
                        .unwrap()
                        .menu
                        .set(Some((1, "minecraft:anvil".to_owned())));
                    game.open_station_client(lp, Station::new(Kind::Anvil, [0; 3]));
                    lp.common.pl.carried = Some(ItemStack::new("minecraft:iron_ingot", 2));

                    assert!(game.remote_menu_ops(
                        lp,
                        &[
                            (None, 0, Input::QuickCraft),
                            (Some(super::INPUT), 1, Input::QuickCraft),
                            (Some(super::INPUT + 1), 1, Input::QuickCraft),
                            (None, 2, Input::QuickCraft),
                        ]
                    ));

                    assert_eq!(
                        *observed.lock().unwrap(),
                        vec![(1, None), (1, None), (1, None), (1, Some(1)), (1, Some(1))]
                    );
                    let station = lp.common.pl.station.as_ref().unwrap();
                    assert_eq!(station.result, Some(ItemStack::new("minecraft:dirt", 1)));
                    assert_eq!(station.anvil.cost, 3);
                    assert_eq!(lp.common.pl.carried, None);
                })
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn anvil_prediction_updates_between_material_consumption_and_left_input_clear() {
        use super::{ItemStack, Kind, Station};
        use mod_api::{AnvilUpdateEvent, Flow, Hooks, HostSide, ModEntry};
        use std::sync::{Arc, Mutex};
        use sunrise_sim::menu::Input;

        struct Observe(Arc<Mutex<Vec<Option<u32>>>>);
        #[mod_api::__subscriptions]
        impl Hooks for Observe {
            fn anvil_update(&self, _: HostSide<'_>, event: &mut AnvilUpdateEvent<'_>) -> Flow {
                self.0
                    .lock()
                    .unwrap()
                    .push(event.inputs.right.map(mod_api::ItemStack::count));
                Flow::Continue
            }
        }
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new(
            "take-observer",
            Box::new(Observe(calls.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, client, "AnvilTake").unwrap();
                    game.client
                        .remote
                        .as_mut()
                        .unwrap()
                        .menu
                        .set(Some((1, "minecraft:anvil".into())));
                    let mut station = Station::new(Kind::Anvil, [0; 3]);
                    let repaired = ItemStack::new("minecraft:iron_sword", 1);
                    let mut worn = repaired.clone();
                    worn.damage = 80;
                    station.inputs[0] = Some(worn);
                    station.inputs[1] = Some(ItemStack::new("minecraft:iron_ingot", 2));
                    station.result = Some(repaired.clone());
                    station.anvil.cost = 2;
                    station.anvil.repair_item_count_cost = 2;
                    game.open_station_client(lp, station);
                    lp.common.pl.experience.level = 10;

                    assert!(game.remote_menu_ops(lp, &[(Some(super::RESULT), 0, Input::Pickup)]));
                    assert_eq!(
                        *calls.lock().unwrap(),
                        [None],
                        "only the intermediate update still has the left input"
                    );
                    let station = lp.common.pl.station.as_ref().unwrap();
                    assert!(station.inputs[..2].iter().all(Option::is_none));
                    assert_eq!(station.result, None);
                    assert_eq!(lp.common.pl.carried, Some(repaired));
                })
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn anvil_update_validates_only_a_changed_output() {
        use super::{AnvilResult, ItemStack, Kind, Station};
        use mod_api::{
            AnvilUpdateEvent, Flow, Hooks, HostSide, ItemStack as ApiStack, ModEntry, StackResult,
        };

        struct Listener;
        #[mod_api::__subscriptions]
        impl Hooks for Listener {
            fn anvil_update(&self, _: HostSide<'_>, event: &mut AnvilUpdateEvent<'_>) -> Flow {
                assert_eq!(event.inputs.left.count(), 2, "captured an over-limit stack");
                assert_eq!(event.edits.output, StackResult::Keep);
                assert_eq!((event.edits.xp_cost, event.edits.material_cost), (1, 1));
                event.edits.xp_cost = -7;
                event.edits.material_cost = -2;
                let item = event.inputs.left.item();
                match event.inputs.name {
                    Some("same") => {
                        event.edits.output = StackResult::Set(event.inputs.vanilla_output.cloned());
                    }
                    Some("replace") => {
                        event.edits.output = StackResult::Set(Some(ApiStack::of(item)));
                    }
                    Some("clear") => event.edits.output = StackResult::Set(None),
                    Some("invalid") => {
                        let invalid = ApiStack::new(item, 3).unwrap();
                        event.edits.output = StackResult::Set(Some(invalid));
                        event.edits.material_cost = 4;
                    }
                    Some("cancel") => return Flow::Cancel,
                    _ => {}
                }
                Flow::Continue
            }
        }

        let mods = vec![ModEntry::new("listener", Box::new(Listener))].into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    let mut station = Station::new(Kind::Anvil, [0; 3]);
                    let sword = |count| ItemStack::new("minecraft:iron_sword", count);
                    station.inputs[0] = Some(sword(2));
                    let vanilla = AnvilResult {
                        result: Some(sword(2)),
                        cost: 1,
                        repair_item_count_cost: 1,
                        only_renaming: true,
                    };
                    for (name, output, only_renaming) in [
                        ("keep", Some(2), true),
                        ("same", Some(2), true),
                        ("replace", Some(1), false),
                        ("clear", None, false),
                    ] {
                        station.anvil = vanilla.clone();
                        game.update_anvil_answer(lp, &mut station, name);
                        assert_eq!(
                            station.anvil,
                            AnvilResult {
                                result: output.map(sword),
                                cost: 0,
                                repair_item_count_cost: 0,
                                only_renaming,
                            },
                            "{name}",
                        );
                    }
                    station.anvil = vanilla.clone();
                    game.update_anvil_answer(lp, &mut station, "invalid");
                    assert_eq!(
                        station.anvil,
                        AnvilResult {
                            result: Some(sword(2)),
                            cost: 0,
                            repair_item_count_cost: 4,
                            only_renaming: true,
                        },
                        "invalid",
                    );
                    station.anvil = vanilla.clone();
                    game.update_anvil_answer(lp, &mut station, "cancel");
                    assert_eq!(station.anvil, AnvilResult::default(), "cancel");
                })
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn tooltip_part_context_tracks_flags_and_client_tick_rate() {
        use mod_api::{
            ClientHost, Hooks, ItemPart, ModEntry, Registrar, TooltipAppendContext, TooltipEvent,
        };
        use std::sync::{Arc, Mutex};

        #[derive(Clone)]
        struct Part(Arc<Mutex<Vec<TooltipAppendContext>>>);
        #[mod_api::sunrise_part]
        impl ItemPart for Part {
            fn tooltip(&self, _: &dyn ClientHost, event: &mut TooltipEvent<'_, '_>) {
                self.0.lock().unwrap().push(*event.context);
                event
                    .lines
                    .push((mod_api::Text::literal("context"), u32::MAX))
                    .unwrap();
            }
        }
        struct Mod(Part);
        #[mod_api::__subscriptions]
        impl Hooks for Mod {
            fn register(&self, registrar: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
                let item = registrar.item_key("minecraft:stick");
                registrar.item_part(item, self.0.clone());
            }
        }
        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![ModEntry::new(
            "tooltip_context",
            Box::new(Mod(Part(heard.clone()))),
        )]
        .into();
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    use sunrise_protocol::{
                        connection::Pipe,
                        packets::play::{self, Clientbound as C},
                    };

                    let stack = super::ItemStack::new("minecraft:stick", 1);
                    let assert_context = |game: &mut crate::game::ClientGame<'_>,
                                          lp: &mut crate::game::ClientTurn,
                                          advanced,
                                          rate| {
                        let lines = game.tooltip_lines(lp, &stack, false, false, advanced);
                        assert!(lines.iter().any(|(text, _)| text.plain() == "context"));
                        let context = heard.lock().unwrap().pop().expect("item tooltip Part ran");
                        assert_eq!(context.advanced, advanced);
                        assert_eq!(context.tick_rate, rate);
                        assert!(!context.creative && !context.nested);
                    };
                    game.clock.set_rate(40.0);
                    assert!(game.native_client_level().is_none());
                    assert_context(game, lp, false, 20.0);

                    let (client, _server) = Pipe::pair();
                    game.connect_local(lp, client, "TooltipContextTest")
                        .unwrap();
                    let ticking =
                        |rate, frozen| C::TickingState(play::TickingState { rate, frozen });
                    let step = || C::TickingStep(play::TickingStep { steps: 4 });
                    game.handle_packet(lp, ticking(37.5, true)).unwrap();
                    game.handle_packet(lp, step()).unwrap();
                    assert_eq!(game.clock.rate(), 20.0, "no level has received a rate");
                    assert_eq!(game.clock.frozen(), game.clock.still());
                    assert!(!game.clock.stepping());

                    let mut spawn = play::SpawnInfo {
                        dimension_type: 0,
                        dimension: "minecraft:overworld".into(),
                        seed: 0,
                        game_type: 0,
                        previous_game_type: None,
                        debug: false,
                        flat: false,
                        last_death: None,
                        portal_cooldown: 0,
                        sea_level: 63,
                    };
                    game.handle_packet(
                        lp,
                        C::Login(play::Login {
                            player_id: 7,
                            hardcore: false,
                            levels: vec![spawn.dimension.clone(), "test:other_level".into()],
                            max_players: 1,
                            chunk_radius: 2,
                            simulation_distance: 2,
                            reduced_debug_info: false,
                            show_death_screen: true,
                            limited_crafting: false,
                            spawn: spawn.clone(),
                            online_mode: false,
                            enforces_secure_chat: false,
                        }),
                    )
                    .unwrap();
                    let first_level = game.native_client_level().expect("Login starts a level");
                    assert_context(game, lp, true, 20.0);

                    game.handle_packet(lp, ticking(37.5, true)).unwrap();
                    game.handle_packet(lp, step()).unwrap();
                    assert_context(game, lp, false, 37.5);

                    game.handle_packet(
                        lp,
                        C::Respawn(play::Respawn {
                            spawn: spawn.clone(),
                            keep: 0,
                        }),
                    )
                    .unwrap();
                    assert_eq!(game.native_client_level(), Some(first_level));
                    assert_context(game, lp, true, 37.5);
                    assert!(game.clock.frozen() && game.clock.stepping());

                    // A different key with the same dimension type still creates a fresh ClientLevel.
                    spawn.dimension = "test:other_level".into();
                    game.handle_packet(lp, C::Respawn(play::Respawn { spawn, keep: 0 }))
                        .unwrap();
                    let next_level = game.native_client_level().expect("Respawn starts a level");
                    assert_ne!(first_level, next_level);
                    assert_context(game, lp, false, 20.0);
                    assert_eq!(game.clock.frozen(), game.clock.still());
                    assert!(!game.clock.stepping());

                    game.handle_packet(lp, ticking(12.5, false)).unwrap();
                    assert_context(game, lp, true, 12.5);
                    assert!(heard.lock().unwrap().is_empty());
                })
            });
        });
    }

    /// A helmet's armour lines go where `ItemStack.addAttributeTooltips` puts them; a mod's
    /// `gather_skipped_attribute_tooltips` takes a slot group out, heading and all, and its
    /// `add_attribute_tooltips` line lands right after what is left, with the local player
    /// handed to both.
    #[test]
    #[ignore = "daily"]
    fn attribute_tooltip_hooks_hide_modifiers_and_add_lines_after_them() {
        use mod_api::{
            self, AddAttributeTooltipsEvent, ClientHost, GatherSkippedAttributeTooltipsEvent,
            Hooks, ModEntry, Mods,
        };
        use std::sync::atomic::{AtomicBool, Ordering};

        static HIDE: AtomicBool = AtomicBool::new(false);
        struct Mod;
        #[mod_api::__subscriptions]
        impl Hooks for Mod {
            fn gather_skipped_attribute_tooltips(
                &self,
                _: &dyn ClientHost,
                event: &mut GatherSkippedAttributeTooltipsEvent<'_>,
            ) {
                assert!(event.player.is_some(), "the ordinary tooltip has a player");
                if HIDE.load(Ordering::Relaxed) {
                    event.skipped_groups.push("head".into());
                }
            }
            fn add_attribute_tooltips(
                &self,
                _: &dyn ClientHost,
                event: &mut AddAttributeTooltipsEvent<'_>,
            ) {
                assert!(event.shown);
                event.lines.push((
                    {
                        let mut line = mod_api::Text::literal("Rune: warding");
                        for _ in 0..mod_api::text::MAX_TEXT_DEPTH {
                            line = mod_api::Text::literal("").append(line);
                        }
                        line
                    },
                    u32::MAX,
                ));
            }
        }
        let mods: Mods = vec![ModEntry::new("runes", Box::new(Mod))].into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    let helmet = super::ItemStack::new("minecraft:diamond_helmet", 1);
                    let plain = |game: &crate::game::ClientGame<'_>,
                                 lp: &mut crate::game::ClientTurn|
                     -> Vec<String> {
                        game.stack_tooltip_lines(lp, &helmet, false, false)
                            .iter()
                            .map(|(text, _)| text.plain())
                            .collect()
                    };
                    HIDE.store(false, Ordering::Relaxed);
                    let shown = plain(game, lp);
                    let heading = shown
                        .iter()
                        .position(|l| l.contains("on Head"))
                        .unwrap_or_else(|| panic!("{shown:?}"));
                    let rune = shown.iter().position(|l| l == "Rune: warding").unwrap();
                    assert!(rune > heading, "after the attribute lines: {shown:?}");
                    HIDE.store(true, Ordering::Relaxed);
                    let hidden = plain(game, lp);
                    assert!(!hidden.iter().any(|l| l.contains("on Head")), "{hidden:?}");
                    assert!(!hidden.iter().any(|l| l.contains("Armor")), "{hidden:?}");
                    assert!(hidden.iter().any(|l| l == "Rune: warding"), "{hidden:?}");
                })
            });
        });
    }
    /// `render_tooltip_gather_components` gets the lines and the part's component as one list
    /// before anything is wrapped or prepared: unset, `max_width` leaves fitting lines alone; a
    /// mod that sets it wraps them with `Font.split`, can add a custom component of its own, and
    /// a cancel draws nothing.
    #[test]
    #[ignore = "daily"]
    fn gathered_tooltip_components_wrap_only_when_a_mod_sets_the_width() {
        use mod_api::{
            self, __private::game::RegistrationContextNew, ClientHost, ClientTooltipComponent,
            Hooks, ModEntry, Mods, RegisterClientTooltipComponentFactoriesEvent,
            RegistrationContext, RenderTooltipGatherComponentsEvent, TooltipComponent,
            TooltipComponentData, TooltipElement, TooltipFont,
        };
        use std::sync::atomic::{AtomicU8, Ordering};
        use sunrise_client::tooltip_components::{TooltipComponentFactories, with_test_factories};
        use sunrise_game_data::text::Text;

        struct KnownData(i32, i32);
        impl TooltipComponentData for KnownData {}

        struct UnknownData;
        impl TooltipComponentData for UnknownData {}

        struct KnownClient(i32, i32);
        impl ClientTooltipComponent for KnownClient {
            fn width(&self, _: &dyn TooltipFont) -> i32 {
                self.0
            }
            fn height(&self, _: &dyn TooltipFont) -> i32 {
                self.1
            }
        }

        static MODE: AtomicU8 = AtomicU8::new(0);
        struct Mod;
        #[mod_api::__subscriptions]
        impl Hooks for Mod {
            fn register_client_tooltip_component_factories(
                &self,
                _: &RegistrationContext,
                event: &mut RegisterClientTooltipComponentFactoriesEvent<'_>,
            ) {
                event
                    .factories
                    .register::<KnownData, KnownClient>(|d| KnownClient(d.0, d.1));
            }
            fn render_tooltip_gather_components(
                &self,
                _: &dyn ClientHost,
                event: &mut RenderTooltipGatherComponentsEvent<'_>,
            ) -> mod_api::Flow {
                assert_eq!(
                    mod_api::__private::item_key_id(event.stack.item()).unwrap(),
                    "minecraft:stick"
                );
                assert_eq!((event.screen_width, event.screen_height), (320, 240));
                assert_eq!(event.max_width, -1);
                match MODE.load(Ordering::Relaxed) {
                    1 => {
                        event.max_width = 40;
                        event.elements.insert(
                            1,
                            TooltipElement::Component(TooltipComponent::custom(KnownData(16, 8))),
                        );
                    }
                    4 => {
                        event
                            .elements
                            .push(TooltipElement::Component(TooltipComponent::custom(
                                UnknownData,
                            )));
                    }
                    3 => {
                        let mut name = mod_api::Text::literal("Name");
                        for _ in 0..mod_api::text::MAX_TEXT_DEPTH {
                            name = mod_api::Text::literal("").append(name);
                        }
                        *event.elements = vec![
                            TooltipElement::Text(name, u32::MAX),
                            TooltipElement::Component(TooltipComponent::custom(KnownData(12, 16))),
                            TooltipElement::Text(mod_api::Text::literal("Second"), u32::MAX),
                            TooltipElement::Text(mod_api::Text::literal("Third"), u32::MAX),
                        ];
                    }
                    2 => return mod_api::Flow::Cancel,
                    _ => {}
                }
                mod_api::Flow::Continue
            }
        }

        let mods: Mods = vec![ModEntry::new("gather", Box::new(Mod))].into();
        mod_platform::testing::with_mods(mods, || {
            let mut factories = TooltipComponentFactories::default();
            {
                crate::game::client_side::native_hooks_client::register_client_tooltip_component_factories::native_register_client_tooltip_component_factories(
                    &RegistrationContext::new(),
                    &mut factories,
                );
            }
            with_test_factories(factories, || {
                super::super::native_entity_refs::tests::with_client_game(|game| {
                    game.with_here(|game, lp| {
                    let stick = super::ItemStack::new("minecraft:stick", 1);
                    let long = Text::literal("one two three four five six seven eight");
                    let lines = vec![(long.clone(), u32::MAX)];
                    let gather = |game: &crate::game::ClientGame<'_>, lp: &mut crate::game::ClientTurn| {
                        game.gather_tooltip_components(lp, &stick, lines.clone(), 10, (320.0, 240.0))
                    };
                    MODE.store(0, Ordering::Relaxed);
                    let plain = gather(game, lp).unwrap_ready();
                    assert_eq!(plain.len(), 1);
                    assert!(plain[0].as_text().is_some());
                    MODE.store(1, Ordering::Relaxed);
                    let elements = gather(game, lp).unwrap_ready();
                    let wrapped: Vec<_> = elements
                        .iter()
                        .filter_map(|e| e.as_text().map(|(text, color)| (text.clone(), color)))
                        .collect();
                    let custom: Vec<_> = elements
                        .iter()
                        .filter_map(|e| e.downcast_ref::<KnownClient>())
                        .collect();
                    let font = &game.client.gui.atlas.font;
                    let expected = font.split_formatted(&long, 40.0);
                    assert!(expected.len() > 1);
                    assert_eq!(
                        wrapped.iter().map(|(t, _)| t.plain()).collect::<Vec<_>>(),
                        expected.iter().map(Text::plain).collect::<Vec<_>>()
                    );
                    assert!(wrapped.iter().all(|(t, _)| font.width_text(t) <= 40.0));
                    assert_eq!(custom.len(), 1);
                    assert_eq!((custom[0].0, custom[0].1), (16, 8));
                    // Wrapping expands text in place, never moving the component behind later text.
                    assert!(
                        elements
                            .last()
                            .and_then(|e| e.downcast_ref::<KnownClient>())
                            .is_some()
                    );
                    // Unregistered custom component aborts preparation with MissingFactory.
                    MODE.store(4, Ordering::Relaxed);
                    assert!(matches!(
                        gather(game, lp),
                        super::tooltip::GatheredTooltip::PrepareError(
                            sunrise_client::tooltip_components::TooltipComponentPrepareError::MissingFactory {
                                owner: Some("gather"),
                                ..
                            }
                        )
                    ));
                    MODE.store(3, Ordering::Relaxed);
                    let mixed = gather(game, lp).unwrap_ready();
                    assert_eq!(mixed.len(), 4);
                    assert!(
                        matches!(mixed[0].as_text(), Some((text, _)) if text.plain() == "Name")
                    );
                    assert!(mixed[1].downcast_ref::<KnownClient>().is_some());
                    assert!(mixed[2].as_text().is_some());
                    assert!(mixed[3].as_text().is_some());
                    MODE.store(2, Ordering::Relaxed);
                    assert!(matches!(
                        gather(game, lp),
                        super::tooltip::GatheredTooltip::Cancelled
                    ));
                })
                });
            });
        });
    }
    #[test]
    fn measured_image_tooltips_position_the_whole_box() {
        use super::tooltip_position;
        let vanilla = |cursor: [i32; 2], screen: [i32; 2], size: [i32; 2]| {
            let [x, y] = mod_api::ClientTooltipPositioner::position_tooltip(
                &mod_api::DefaultTooltipPositioner,
                screen,
                cursor,
                size,
            );
            (x as f32, y as f32)
        };
        assert_eq!(
            tooltip_position((50.0, 90.0), (200.0, 160.0), (40.0, 8.0)),
            (62.0, 78.0)
        );
        assert_eq!(
            tooltip_position((50.0, 90.0), (200.0, 160.0), (40.0, 8.0)),
            vanilla([50, 90], [200, 160], [40, 8])
        );
        // A wide image makes the whole tooltip move to the other side.
        assert_eq!(
            tooltip_position((90.0, 90.0), (200.0, 160.0), (128.0, 42.0)),
            (4.0, 78.0)
        );
        assert_eq!(
            tooltip_position((90.0, 90.0), (200.0, 160.0), (128.0, 42.0)),
            vanilla([90, 90], [200, 160], [128, 42])
        );
        // Its height participates in the existing bottom-edge adjustment too.
        assert_eq!(
            tooltip_position((90.0, 90.0), (200.0, 80.0), (128.0, 42.0)),
            (4.0, 35.0)
        );
        assert_eq!(
            tooltip_position((90.0, 90.0), (200.0, 80.0), (128.0, 42.0)),
            vanilla([90, 90], [200, 80], [128, 42])
        );
    }
    use super::*;

    #[test]
    fn enchanting_book_opens_with_offers_and_turns_for_a_new_item() {
        let mut book = EnchantBook::new(LegacyRandom::new(0));
        // No offers: the book stays shut and on its page.
        book.tick(None, [0; 3]);
        assert_eq!(book.at(1.0), (0.0, 0.0));
        // An item with offers: it opens 0.2 a tick and picks a page
        // more than one away to turn to.
        let sword = ItemStack::new("minecraft:diamond_sword", 1);
        book.tick(Some(&sword), [3, 10, 30]);
        assert!((book.open - 0.2).abs() < 1e-6);
        assert!((book.flip_t - book.flip).abs() > 1.0 - 0.2);
        let target = book.flip_t;
        for _ in 0..60 {
            book.tick(Some(&sword), [3, 10, 30]);
        }
        assert_eq!(book.open, 1.0);
        assert!(
            (book.flip - target).abs() < 0.05,
            "{} {}",
            book.flip,
            target
        );
        // The same item keeps the page; taking it out closes the book.
        assert_eq!(book.flip_t, target);
        for _ in 0..6 {
            book.tick(None, [0; 3]);
        }
        assert_eq!(book.open, 0.0);
        assert_ne!(book.flip_t, target);
        let (open, _) = book.at(0.5);
        assert!(open < 1e-6);
    }

    #[test]
    fn stonecutter_scroller_rows() {
        // 26 recipes = 7 rows, 4 below the grid.
        assert_eq!(stonecutter_offscreen_rows(26), 4);
        assert_eq!(stonecutter_start(26, 0.0), 0);
        assert_eq!(stonecutter_start(26, 0.5), 8);
        assert_eq!(stonecutter_start(26, 0.6), 8);
        assert_eq!(stonecutter_start(26, 0.65), 12);
        assert_eq!(stonecutter_start(26, 1.0), 16);
    }
    #[test]
    fn stonecutter_drag_follows_the_cursor() {
        // The scroller's middle sits under the cursor, within its track.
        assert_eq!(stonecutter_drag_offs(0.0), 0.0);
        assert_eq!(stonecutter_drag_offs(21.5), 0.0);
        assert_eq!(stonecutter_drag_offs(21.5 + 39.0 / 2.0), 0.5);
        assert_eq!(stonecutter_drag_offs(21.5 + 39.0), 1.0);
        assert_eq!(stonecutter_drag_offs(200.0), 1.0);
    }
    #[test]
    fn stonecutter_wheel_moves_one_row() {
        let mut s = Station::new(Kind::Stonecutter, [0, 0, 0]);
        let mut ui = StationUi::new();
        s.inputs[0] = Some(ItemStack::new("minecraft:stone", 1));
        s.stone.recipes = (0..26).collect();
        assert!(s.stonecutter_scrolls());
        let offs = ui.scroll + 1.0 / 4.0;
        crate::game::client_side::stations_client::stonecutter_scroll_to(&s, &mut ui, offs);
        assert_eq!(ui.start, 4);
        let offs = ui.scroll + 5.0;
        crate::game::client_side::stations_client::stonecutter_scroll_to(&s, &mut ui, offs);
        assert_eq!((ui.scroll, ui.start), (1.0, 16));
        s.stone.recipes.truncate(12);
        assert!(!s.stonecutter_scrolls());
    }
}

#[cfg(feature = "client")]
#[cfg(test)]
pub(in crate::game) mod cycling_tests {
    use super::*;

    #[test]
    fn an_empty_slot_cycles_its_icons_every_30_ticks_and_fades_the_next_in_over_4() {
        let icons = ["helmet", "sword", "chestplate"];
        let mut slot = CyclingSlot::default();
        slot.advance(100, &icons);
        // The first icon, fully shown, until the 30th tick.
        assert_eq!(slot.shown(0.5), vec![("helmet", 1.0)]);
        slot.advance(129, &icons);
        assert_eq!(slot.shown(0.5), vec![("helmet", 1.0)]);
        // The 30th tick moves to the next icon, which fades in over 4 ticks while the
        // one before fades out.
        slot.advance(130, &icons);
        assert_eq!(slot.shown(0.0), vec![("helmet", 1.0), ("sword", 0.0)]);
        assert_eq!(slot.shown(2.0), vec![("helmet", 0.5), ("sword", 0.5)]);
        assert_eq!(slot.shown(4.0), vec![("sword", 1.0)]);
        // A new list starts again from its first icon, keeping the tick count.
        slot.advance(131, &["ingot"]);
        assert_eq!(slot.shown(0.0), vec![("ingot", 1.0)]);
        // No icons, nothing shown.
        slot.advance(132, &[]);
        assert!(slot.shown(0.0).is_empty());
    }

    #[test]
    fn the_icons_of_a_smithing_slot_follow_the_template() {
        let (base, n, additions, m) =
            smithing_slot_icons(Some("minecraft:netherite_upgrade_smithing_template"));
        assert_eq!(base[..n].len(), 11);
        assert_eq!(additions[..m], ["ingot"]);
        let (base, n, additions, m) =
            smithing_slot_icons(Some("minecraft:coast_armor_trim_smithing_template"));
        assert_eq!(base[..n], ["helmet", "chestplate", "leggings", "boots"]);
        assert_eq!(additions[..m].len(), 7);
        assert_eq!(smithing_slot_icons(Some("minecraft:stick")).1, 0);
        assert_eq!(smithing_slot_icons(None).3, 0);
    }

    /// `render_tooltip_pre` sees a tooltip's prepared components, stack, positioner, font and
    /// screen, can move the point it hangs from, and cancels it; with no mod the point is the
    /// cursor's.
    #[test]
    #[ignore = "daily"]
    fn a_tooltip_pre_answer_moves_or_cancels_the_tooltip() {
        if crate::game::native_entity_refs::tests::run_fresh_cases(
            "game::client_side::stations::cycling_tests::a_tooltip_pre_answer_moves_or_cancels_the_tooltip",
            "SUNRISE_TOOLTIP_PRE_ANSWER_CASE",
            &["pre"],
        ) {
            return;
        }
        use mod_api::{self, ClientHost, Hooks, Identifier, ModEntry, Mods, RenderTooltipPreEvent};
        use std::sync::atomic::{AtomicU8, Ordering};

        static MODE: AtomicU8 = AtomicU8::new(0);
        struct Mod;
        #[mod_api::__subscriptions]
        impl Hooks for Mod {
            fn render_tooltip_pre(
                &self,
                _: &dyn ClientHost,
                event: &mut RenderTooltipPreEvent<'_>,
            ) -> mod_api::Flow {
                assert_eq!(event.components.len(), 1);
                assert!(
                    matches!(event.components[0].as_text(), Some((t, _)) if *t == mod_api::Text::literal("Tip"))
                );
                assert_eq!((event.place.x, event.place.y), (10, 20));
                assert_eq!(event.screen, [320.0, 240.0]);
                assert_eq!(*event.font, Identifier::parse("minecraft:default").unwrap());
                assert_eq!(
                    event.positioner.position_tooltip(
                        [320, 240],
                        [event.place.x, event.place.y],
                        [60, 20]
                    ),
                    [22, 8]
                );
                match MODE.load(Ordering::Relaxed) {
                    1 => {
                        event.place.x = 50;
                        event.place.y = 60;
                    }
                    2 => {
                        event.draw.gui_draw_item_with(
                            &mod_api::ItemStack::new(
                                mod_api::__private::item_key("minecraft:diamond").unwrap(),
                                5,
                            )
                            .unwrap(),
                            [16.0, 32.0],
                            Some("7"),
                        );
                        return mod_api::Flow::Cancel;
                    }
                    3 => {
                        *event.font = Identifier::parse("minecraft:alt").unwrap();
                    }
                    _ => {}
                }
                mod_api::Flow::Continue
            }
        }
        let default_font = Identifier::parse("minecraft:default").unwrap();
        let alt_font = Identifier::parse("minecraft:alt").unwrap();
        let mut components = vec![super::tooltip::PreparedTooltipItem::Text {
            text: Text::literal("Tip"),
            color: u32::MAX,
        }];
        let mods: Mods = vec![ModEntry::new("pre", Box::new(Mod))].into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    let mut batch = HudBatch::scratch([320, 240]);
                    let anchor = super::tooltip::quantize_tooltip_anchor((10.6, 20.4));
                    let mut pre =
                        |game: &crate::game::ClientGame<'_>, lp: &mut crate::game::ClientTurn| {
                            game.tooltip_pre_components(
                                lp,
                                &mut batch,
                                None,
                                &mut components,
                                anchor,
                                &mod_api::DefaultTooltipPositioner,
                            )
                            .map(|(anchor, font)| (anchor, font.into_owned()))
                        };
                    MODE.store(0, Ordering::Relaxed);
                    assert_eq!(pre(game, lp), Some(([10, 20], default_font.clone())));
                    MODE.store(1, Ordering::Relaxed);
                    assert_eq!(pre(game, lp), Some(([50, 60], default_font.clone())));
                    MODE.store(3, Ordering::Relaxed);
                    assert_eq!(pre(game, lp), Some(([10, 20], alt_font.clone())));
                    MODE.store(2, Ordering::Relaxed);
                    assert_eq!(pre(game, lp), None);
                    assert!(
                        !batch.vertices.is_empty(),
                        "custom drawing survives tooltip cancellation"
                    );
                })
            });
        });
    }

    #[test]
    fn tooltip_position_rounds_and_stays_within_bounds() {
        let (x, y) = tooltip_position((10.3, 20.7), (640.0, 360.0), (100.0, 20.0));
        assert_eq!((x, y), (22.0, 9.0));

        // When overflowing right boundary, flips to left (DefaultTooltipPositioner: x - 24 - w)
        let (x, _y) = tooltip_position((600.0, 50.0), (640.0, 360.0), (100.0, 20.0));
        assert_eq!(x, 488.0);

        // Clamps to min 4.0 margin
        let (x, y) = tooltip_position((50.0, 50.0), (100.0, 100.0), (120.0, 20.0));
        assert_eq!(x, 4.0);
        assert_eq!(y, 38.0);

        // Near top screen edge (vanilla DefaultTooltipPositioner applies no top clamp)
        let (_x, y) = tooltip_position((50.0, 5.0), (640.0, 360.0), (100.0, 20.0));
        assert_eq!(y, -7.0);
    }
}

use sunrise_gameplay_common::game::side_ops::blocks::BlocksSideGameExt as _;

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;

use sunrise_gameplay_common::game::api_values_common::ApiValuesCommonGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

use sunrise_gameplay_common::game::stack_names::StackNamesGameExt1 as _;

use sunrise_gameplay_common::game::stations_common::StationsCommonGameExt1 as _;
