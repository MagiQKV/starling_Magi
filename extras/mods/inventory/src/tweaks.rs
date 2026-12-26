//! Mouse Tweaks-style drags and scroll-wheel transfers on the typed mod API.
//!
//! Destination selection for scroll-wheel pushes and pulls follows YaLTeR's
//! Mouse Tweaks (`YaLTeR/MouseTweaks@e8ecd08ed94192f6f19d3cbb630707c8670a4d66`,
//! BSD-3-Clause, `Main.java`: `findPushSlots` and `findPullSlot`), scanning
//! candidate destination slots with `MenuRef::slot_holds` (predicted
//! `Slot.mayPlace` + `Slot.getMaxStackSize`) and prioritizing partial
//! compatible stacks before empty slots, while preserving Sunrise's furnace
//! (smeltable -> input, fuel -> fuel), crafting table, and player inventory
//! (armor / offhand) routing.
use crate::sorting::stack_max_size;
use mod_api::{
    ClientHost, DragKind, ItemResource, ItemStack, MenuClick, MenuRef, MenuSlotKind, MouseButton,
    ScreenView,
};

/// Menus where Mouse Tweaks runs: player inventory, chest-like containers,
/// furnaces, and crafting tables. Workstations whose slots cost or trigger
/// something (anvils, enchanting, merchants, beacons, crafters) stay vanilla.
pub fn tweak_menu(menu: Option<&str>) -> bool {
    match menu {
        None => true,
        Some(name) => {
            name == "inventory"
                || name.starts_with("minecraft:generic_9x")
                || matches!(
                    name,
                    "minecraft:shulker_box"
                        | "minecraft:hopper"
                        | "minecraft:generic_3x3"
                        | "minecraft:furnace"
                        | "minecraft:blast_furnace"
                        | "minecraft:smoker"
                        | "minecraft:crafting"
                )
        }
    }
}

/// Active drag state tracked from press to release.
#[derive(Clone, Debug)]
struct Drag {
    right: bool,
    /// Carried stack at press and its remaining count as our clicks change it
    /// (a remote server may answer later).
    held: Option<ItemStack>,
    /// True once our drag took over (vanilla's quick-craft was skipped/cancelled).
    active: bool,
    /// True when we cancelled the initial press (so we must also cancel its release).
    cancelled_press: bool,
    visited: Vec<usize>,
}

#[derive(Default)]
pub struct TweaksState {
    drag: Option<Drag>,
    /// Fractional wheel accumulator (trackpads scroll in fractions).
    wheel: f64,
}

impl TweaksState {
    pub fn reset(&mut self) {
        self.drag = None;
        self.wheel = 0.0;
    }

    /// Handle a mouse press over a container screen (`screen_mouse_button_pressed_pre`).
    /// Returns `true` if the press should be cancelled (RMB drag took it).
    pub fn on_press(
        &mut self,
        host: &mut dyn ClientHost,
        screen: &ScreenView<'_>,
        menu: MenuRef,
        slot: Option<usize>,
        button: i32,
        shift: bool,
    ) -> bool {
        self.drag = None;
        if screen.id != "inventory" || !tweak_menu(screen.menu) {
            return false;
        }
        let right = match button {
            0 => false,
            1 => true,
            _ => return false,
        };
        let Some(slot) = slot else {
            return false;
        };
        let Some(kinds) = menu.slot_kinds(host) else {
            return false;
        };
        let Some(&kind) = kinds.get(slot) else {
            return false;
        };
        // Never start a drag on a crafting result slot (furnace output is allowed for LMB).
        if kind == MenuSlotKind::Result && (right || !is_furnace(screen.menu)) {
            return false;
        }
        let held = menu.carried(host).flatten();
        if right {
            if shift || held.is_none() || kind == MenuSlotKind::Result {
                return false;
            }
            let mut drag = Drag {
                right: true,
                held,
                active: true,
                cancelled_press: true,
                visited: vec![slot],
            };
            place_one(host, menu, &mut drag, slot);
            self.drag = Some(drag);
            return true;
        }
        if held.is_some() || shift {
            self.drag = Some(Drag {
                right: false,
                held,
                active: false,
                cancelled_press: false,
                visited: vec![slot],
            });
        }
        false
    }

    /// Handle pointer movement while a button is held (`screen_mouse_dragged_pre`).
    /// Returns `true` if the drag movement should be cancelled (so vanilla's
    /// quick-craft does not grow).
    pub fn on_drag(
        &mut self,
        host: &mut dyn ClientHost,
        screen: &ScreenView<'_>,
        menu: MenuRef,
        slot: Option<usize>,
        button: i32,
        shift: bool,
    ) -> bool {
        let Some(mut drag) = self.drag.take() else {
            return false;
        };
        let expected_button = if drag.right { 1 } else { 0 };
        if screen.id != "inventory" || !tweak_menu(screen.menu) || button != expected_button {
            return false;
        }
        let was_active = drag.active;
        let kinds = menu.slot_kinds(host);
        let entered = slot.filter(|&s| {
            !drag.visited.contains(&s)
                && kinds.as_ref().and_then(|k| k.get(s)).is_some_and(|&kind| {
                    kind != MenuSlotKind::Result || (!drag.right && is_furnace(screen.menu))
                })
        });
        if let Some(slot) = entered {
            drag.visited.push(slot);
            let stack = menu.slot(host, slot).flatten();
            if drag.right {
                place_one(host, menu, &mut drag, slot);
            } else if let Some(held) = drag.held.clone() {
                // Holding a stack: gather matching slots (or quick-move with Shift)
                // only while vanilla's quick-craft drag has not spread past 1 slot.
                let spread = menu.quick_craft_slot_count(host).is_some_and(|n| n > 1);
                if let Some(s) = stack.filter(|s| s.is_stackable_with(&held))
                    && (drag.active || !spread)
                {
                    if !drag.active {
                        drag.active = true;
                        let _ = menu.cancel_quick_craft(host);
                    }
                    if shift {
                        let _ = menu.click(host, &[MenuClick::QuickMove { slot }]);
                    } else {
                        let max = stack_max_size(host, &s);
                        if held.count() + s.count() <= max
                            && menu.click(
                                host,
                                &[
                                    MenuClick::Pickup {
                                        slot: Some(slot),
                                        button: MouseButton::Left,
                                    },
                                    MenuClick::Pickup {
                                        slot: Some(slot),
                                        button: MouseButton::Left,
                                    },
                                ],
                            )
                        {
                            let mut next = held;
                            let _ = next.set_count(next.count() + s.count());
                            drag.held = Some(next);
                        }
                    }
                }
            } else if shift && stack.is_some() {
                drag.active = true;
                let _ = menu.click(host, &[MenuClick::QuickMove { slot }]);
            }
        }
        let owned = drag.active || was_active;
        self.drag = Some(drag);
        owned
    }

    /// Handle mouse button release (`screen_mouse_button_released_pre`).
    /// Only cancels the release when we cancelled the matching press (RMB drag);
    /// for an LMB drag we cancelled via `MenuRef::cancel_quick_craft`, vanilla's
    /// release cleanup swallows the release cleanly without committing anything.
    pub fn on_release(&mut self, button: i32) -> bool {
        let Some(drag) = self.drag.as_ref() else {
            return false;
        };
        let expected_button = if drag.right { 1 } else { 0 };
        if button != expected_button {
            return false;
        }
        let drag = self.drag.take().unwrap();
        drag.cancelled_press
    }

    /// Handle unhandled scroll-wheel input (`screen_mouse_scrolled_post`, which
    /// runs after vanilla's `bundle_scroll` and screen scrollbars).
    pub fn on_scroll(
        &mut self,
        host: &mut dyn ClientHost,
        screen: &ScreenView<'_>,
        menu: MenuRef,
        slot: Option<usize>,
        delta_y: f64,
    ) {
        if screen.id != "inventory"
            || !tweak_menu(screen.menu)
            || menu.carried(host).flatten().is_some()
        {
            return;
        }
        let Some(slot) = slot else {
            self.wheel = 0.0;
            return;
        };
        if self.wheel != 0.0 && self.wheel.signum() != delta_y.signum() {
            self.wheel = 0.0;
        }
        self.wheel += delta_y;
        let steps = self.wheel.trunc();
        self.wheel -= steps;
        for _ in 0..steps.abs() as u32 {
            if steps < 0.0 {
                tweak_push(host, screen.menu, menu, slot);
            } else {
                tweak_pull(host, screen.menu, menu, slot);
            }
        }
    }
}

fn is_furnace(menu: Option<&str>) -> bool {
    matches!(
        menu,
        Some("minecraft:furnace" | "minecraft:blast_furnace" | "minecraft:smoker")
    )
}

fn furnace_recipe_kind(menu: Option<&str>) -> Option<&'static str> {
    match menu {
        Some("minecraft:furnace") => Some("minecraft:smelting"),
        Some("minecraft:blast_furnace") => Some("minecraft:blasting"),
        Some("minecraft:smoker") => Some("minecraft:smoking"),
        _ => None,
    }
}

/// Put one item (`one == true`) or the carried stack (`one == false`) into `slot`
/// using a 1-slot `QuickCraft` drag so a server whose hand was emptied (e.g. fuel
/// just burned) ignores it instead of picking up what's in `slot`.
fn slot_put(host: &mut dyn ClientHost, menu: MenuRef, slot: usize, one: bool) -> bool {
    let kind = if one { DragKind::One } else { DragKind::Split };
    menu.click(
        host,
        &[MenuClick::Drag {
            kind,
            slots: vec![slot],
        }],
    )
}

fn slot_takes_one(host: &dyn ClientHost, menu: MenuRef, slot: usize, stack: &ItemStack) -> bool {
    let cap = menu.slot_holds(host, slot, stack).unwrap_or(0);
    if cap == 0 {
        return false;
    }
    match menu.slot(host, slot).flatten() {
        None => true,
        Some(have) => have.is_stackable_with(stack) && have.count() < cap,
    }
}

fn place_one(host: &mut dyn ClientHost, menu: MenuRef, drag: &mut Drag, slot: usize) {
    let Some(held) = drag.held.clone() else {
        return;
    };
    if slot_takes_one(host, menu, slot, &held) && slot_put(host, menu, slot, true) {
        let rem = held.count() - 1;
        drag.held = (rem > 0).then(|| {
            let mut next = held;
            let _ = next.set_count(rem);
            next
        });
    }
}

fn player_slots_reverse(kinds: &[MenuSlotKind]) -> Vec<usize> {
    let mut hotbar = Vec::with_capacity(9);
    let mut main = Vec::with_capacity(27);
    for (i, &k) in kinds.iter().enumerate() {
        if let MenuSlotKind::Player(p) = k {
            if p < 9 {
                hotbar.push((p, i));
            } else if p < 36 {
                main.push((p, i));
            }
        }
    }
    hotbar.sort_by_key(|b| std::cmp::Reverse(b.0));
    main.sort_by_key(|b| std::cmp::Reverse(b.0));
    hotbar.into_iter().chain(main).map(|(_, i)| i).collect()
}

fn player_slots_forward(kinds: &[MenuSlotKind], main_only: bool, hotbar_only: bool) -> Vec<usize> {
    let mut out = Vec::new();
    for (i, &k) in kinds.iter().enumerate() {
        if let MenuSlotKind::Player(p) = k {
            let keep = if main_only {
                (9..36).contains(&p)
            } else if hotbar_only {
                p < 9
            } else {
                p < 36
            };
            if keep {
                out.push((p, i));
            }
        }
    }
    if main_only || hotbar_only {
        out.sort_by_key(|&(p, _)| p);
    } else {
        // Main (9..36) first, then hotbar (0..9), matching vanilla quickMoveStack.
        out.sort_by_key(|&(p, _)| if p >= 9 { p - 9 } else { p + 27 });
    }
    out.into_iter().map(|(_, i)| i).collect()
}

/// Candidate slots on the opposite side for wheel-up (`tweak_pull`).
fn other_side(menu_id: Option<&str>, kinds: &[MenuSlotKind], slot: usize) -> Vec<usize> {
    let Some(&kind) = kinds.get(slot) else {
        return Vec::new();
    };
    let container_slots: Vec<usize> = kinds
        .iter()
        .enumerate()
        .filter_map(|(i, &k)| {
            let is_container = match k {
                MenuSlotKind::Storage => true,
                MenuSlotKind::Input | MenuSlotKind::Result if is_furnace(menu_id) => true,
                MenuSlotKind::CraftingGrid => menu_id == Some("minecraft:crafting"),
                _ => false,
            };
            is_container.then_some(i)
        })
        .collect();
    match kind {
        MenuSlotKind::Storage => player_slots_reverse(kinds),
        MenuSlotKind::Input | MenuSlotKind::Result if is_furnace(menu_id) => {
            player_slots_reverse(kinds)
        }
        MenuSlotKind::CraftingGrid if menu_id == Some("minecraft:crafting") => {
            player_slots_reverse(kinds)
        }
        MenuSlotKind::Player(p) if p < 36 && !container_slots.is_empty() => container_slots,
        MenuSlotKind::Player(p) if p < 9 => player_slots_forward(kinds, true, false),
        MenuSlotKind::Player(p) if (9..36).contains(&p) => player_slots_forward(kinds, false, true),
        _ => Vec::new(),
    }
}

/// Candidate destination slots in priority order for wheel-down (`tweak_push`),
/// matching Sunrise's menu routing and YaLTeR/MouseTweaks `findPushSlots`.
fn push_candidates(
    host: &dyn ClientHost,
    menu_id: Option<&str>,
    menu: MenuRef,
    kinds: &[MenuSlotKind],
    slot: usize,
    stack: &ItemStack,
) -> Vec<usize> {
    let Some(&kind) = kinds.get(slot) else {
        return Vec::new();
    };
    // Result slots always go to player inventory (hotbar reverse, then main reverse).
    if kind == MenuSlotKind::Result {
        return player_slots_reverse(kinds);
    }
    if let Some(recipe_kind) = furnace_recipe_kind(menu_id) {
        return match kind {
            MenuSlotKind::Input => player_slots_forward(kinds, false, false),
            MenuSlotKind::Player(p) if p < 36 => {
                // Smeltable -> slot 0 (input); fuel -> slot 1 (fuel); else hotbar <-> main.
                let smeltable = host.recipes_of_type(recipe_kind).iter().any(|r| {
                    r.ingredients
                        .first()
                        .is_some_and(|ing| ing.test(host, stack))
                });
                if smeltable {
                    return vec![0];
                }
                if menu.slot_holds(host, 1, stack).unwrap_or(0) > 0 {
                    return vec![1];
                }
                if p < 9 {
                    player_slots_forward(kinds, true, false)
                } else {
                    player_slots_forward(kinds, false, true)
                }
            }
            _ => Vec::new(),
        };
    }
    if menu_id == Some("minecraft:crafting") {
        return match kind {
            MenuSlotKind::CraftingGrid => player_slots_forward(kinds, false, false),
            MenuSlotKind::Player(p) if p < 36 => {
                let mut out: Vec<usize> = kinds
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &k)| (k == MenuSlotKind::CraftingGrid).then_some(i))
                    .collect();
                if p < 9 {
                    out.extend(player_slots_forward(kinds, true, false));
                } else {
                    out.extend(player_slots_forward(kinds, false, true));
                }
                out
            }
            _ => Vec::new(),
        };
    }
    // Plain player inventory (no container open).
    if menu_id.is_none() || menu_id == Some("inventory") {
        return match kind {
            MenuSlotKind::CraftingGrid => player_slots_forward(kinds, false, false),
            MenuSlotKind::Player(p) if p >= 36 => player_slots_forward(kinds, false, false),
            MenuSlotKind::Player(p) => {
                let mut out = Vec::new();
                // Check armor slots (36..=39) if empty and valid.
                for (i, &k) in kinds.iter().enumerate() {
                    if let MenuSlotKind::Player(ap) = k
                        && (36..=39).contains(&ap)
                        && menu.slot(host, i).flatten().is_none()
                        && menu.slot_holds(host, i, stack).unwrap_or(0) > 0
                    {
                        out.push(i);
                    }
                }
                // Check offhand (40) if empty and item is offhand-equippable (e.g. shield).
                if ItemResource::of(stack)
                    .equippable_slot(host)
                    .is_some_and(|s| s == "offhand")
                    && let Some(offhand) = kinds.iter().position(|&k| k == MenuSlotKind::Player(40))
                    && menu.slot(host, offhand).flatten().is_none()
                {
                    out.push(offhand);
                }
                if p < 9 {
                    out.extend(player_slots_forward(kinds, true, false));
                } else {
                    out.extend(player_slots_forward(kinds, false, true));
                }
                out
            }
            _ => Vec::new(),
        };
    }
    // Chest-like containers (generic_9x*, shulker_box, hopper, generic_3x3).
    match kind {
        MenuSlotKind::Storage => player_slots_reverse(kinds),
        MenuSlotKind::Player(p) if p < 36 => kinds
            .iter()
            .enumerate()
            .filter_map(|(i, &k)| (k == MenuSlotKind::Storage).then_some(i))
            .collect(),
        _ => Vec::new(),
    }
}

/// `YaLTeR/MouseTweaks` `Main.java:findPushSlots` over `candidates`: partial
/// compatible stacks first, then empty slots that accept `stack`, skipping
/// `Result` slots and `source`. Returns `None` when `must_distribute_all` is
/// set and not all `item_count` items fit.
fn find_push_slots(
    host: &dyn ClientHost,
    menu: MenuRef,
    kinds: &[MenuSlotKind],
    source: usize,
    stack: &ItemStack,
    candidates: &[usize],
    mut item_count: u32,
    must_distribute_all: bool,
) -> Vec<usize> {
    let mut partial = Vec::new();
    let mut empty = Vec::new();
    for &target in candidates {
        if item_count == 0 {
            break;
        }
        if target == source || kinds.get(target) == Some(&MenuSlotKind::Result) {
            continue;
        }
        let cap = menu.slot_holds(host, target, stack).unwrap_or(0);
        if cap == 0 {
            continue;
        }
        match menu.slot(host, target).flatten() {
            None => empty.push((target, cap)),
            Some(have) if have.is_stackable_with(stack) && have.count() < cap => {
                let room = cap - have.count();
                partial.push(target);
                item_count = item_count.saturating_sub(room);
            }
            Some(_) => {}
        }
    }
    for (target, cap) in empty {
        if item_count == 0 {
            break;
        }
        partial.push(target);
        item_count = item_count.saturating_sub(cap);
    }
    if must_distribute_all && item_count > 0 {
        return Vec::new();
    }
    partial
}

/// Wheel down: send one item of `slot` to where a push routes it. For a result
/// slot, take one craft (or the whole furnace output) only when it all fits.
fn tweak_push(host: &mut dyn ClientHost, menu_id: Option<&str>, menu: MenuRef, slot: usize) {
    let Some(stack) = menu.slot(host, slot).flatten() else {
        return;
    };
    let Some(kinds) = menu.slot_kinds(host) else {
        return;
    };
    let is_result = kinds.get(slot) == Some(&MenuSlotKind::Result);
    let candidates = push_candidates(host, menu_id, menu, &kinds, slot, &stack);
    let count = if is_result { stack.count() } else { 1 };
    let landing = find_push_slots(
        host,
        menu,
        &kinds,
        slot,
        &stack,
        &candidates,
        count,
        is_result,
    );
    let Some(&first) = landing.first() else {
        return;
    };
    if is_result {
        if menu.click(
            host,
            &[MenuClick::Pickup {
                slot: Some(slot),
                button: MouseButton::Left,
            }],
        ) {
            for target in landing {
                let _ = slot_put(host, menu, target, false);
            }
        }
        return;
    }
    if menu.click(
        host,
        &[MenuClick::Pickup {
            slot: Some(slot),
            button: MouseButton::Left,
        }],
    ) {
        let _ = slot_put(host, menu, first, true);
        if stack.count() > 1 {
            let _ = slot_put(host, menu, slot, false);
        }
    }
}

/// Wheel up: bring one item of the same kind from the opposite side into `slot`.
/// Never pulls into or out of a result slot.
fn tweak_pull(host: &mut dyn ClientHost, menu_id: Option<&str>, menu: MenuRef, slot: usize) {
    let Some(stack) = menu.slot(host, slot).flatten() else {
        return;
    };
    let Some(kinds) = menu.slot_kinds(host) else {
        return;
    };
    if kinds.get(slot) == Some(&MenuSlotKind::Result) || !slot_takes_one(host, menu, slot, &stack) {
        return;
    }
    let source = other_side(menu_id, &kinds, slot).into_iter().find_map(|s| {
        if kinds.get(s) == Some(&MenuSlotKind::Result) {
            return None;
        }
        let v = menu.slot(host, s).flatten()?;
        v.is_stackable_with(&stack).then_some((s, v.count()))
    });
    let Some((source, count)) = source else {
        return;
    };
    if menu.click(
        host,
        &[MenuClick::Pickup {
            slot: Some(source),
            button: MouseButton::Left,
        }],
    ) {
        let _ = slot_put(host, menu, slot, true);
        if count > 1 {
            let _ = slot_put(host, menu, source, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tweak_menu_allows_expected_menus_and_rejects_workstations() {
        assert!(tweak_menu(None));
        assert!(tweak_menu(Some("inventory")));
        assert!(tweak_menu(Some("minecraft:generic_9x3")));
        assert!(tweak_menu(Some("minecraft:shulker_box")));
        assert!(tweak_menu(Some("minecraft:hopper")));
        assert!(tweak_menu(Some("minecraft:generic_3x3")));
        assert!(tweak_menu(Some("minecraft:furnace")));
        assert!(tweak_menu(Some("minecraft:blast_furnace")));
        assert!(tweak_menu(Some("minecraft:smoker")));
        assert!(tweak_menu(Some("minecraft:crafting")));
        assert!(!tweak_menu(Some("minecraft:anvil")));
        assert!(!tweak_menu(Some("minecraft:enchantment")));
        assert!(!tweak_menu(Some("minecraft:merchant")));
        assert!(!tweak_menu(Some("minecraft:beacon")));
        assert!(!tweak_menu(Some("minecraft:crafter_3x3")));
        assert!(!tweak_menu(Some("sunrise:mount1")));
    }

    #[test]
    fn other_side_routes_chest_and_player_inventory() {
        // 3-row chest (0..27 Storage) + player main (27..54 -> Player(9..36)) + hotbar (54..63 -> Player(0..9))
        let mut kinds = vec![MenuSlotKind::Storage; 27];
        for p in 9..36 {
            kinds.push(MenuSlotKind::Player(p));
        }
        for p in 0..9 {
            kinds.push(MenuSlotKind::Player(p));
        }
        // Chest slot -> hotbar reversed (62..=54), then main reversed (53..=27).
        let from_chest = other_side(Some("minecraft:generic_9x3"), &kinds, 0);
        assert_eq!(from_chest.len(), 36);
        assert_eq!(from_chest[0], 62);
        assert_eq!(from_chest[8], 54);
        assert_eq!(from_chest[9], 53);
        assert_eq!(from_chest[35], 27);
        // Player slot -> chest slots 0..27.
        let from_player = other_side(Some("minecraft:generic_9x3"), &kinds, 54);
        assert_eq!(from_player, (0..27).collect::<Vec<_>>());
    }
}
