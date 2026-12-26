//! Inventory sorting: sort buttons on the player inventory and chest-like
//! containers, optional sort key (keyboard or mouse button), creative search
//! tab ranking, and left-click execution via `MenuRef::click`.
use crate::plan;
use mod_api::{
    ClientHost, DrawContext, ItemKey, ItemStack, MenuClick, MenuRef, MenuSlotKind, MouseButton,
    ScreenView, Tag,
};
use std::collections::HashMap;

/// A sort button's side in GUI pixels.
const SORT_BUTTON: f32 = 9.0;
const EDGE: u32 = 0xFF37_3737;
const FACE: u32 = 0xFFA0_A0A0;
const FACE_LIT: u32 = 0xFFDC_DCDC;

pub fn chest_like(menu: &str) -> bool {
    menu.starts_with("minecraft:generic_9x") || menu == "minecraft:shulker_box"
}

/// Sort buttons for the open container screen: `(top_left_gui_pos, menu_slot_indices)`.
pub fn buttons(
    host: &dyn ClientHost,
    screen: &ScreenView<'_>,
    menu: MenuRef,
) -> Vec<([f32; 2], Vec<usize>)> {
    if screen.id != "inventory" {
        return Vec::new();
    }
    let is_chest_like = match screen.menu {
        None => false,
        Some(m) if chest_like(m) => true,
        Some(_) => return Vec::new(),
    };
    let Some(kinds) = menu.slot_kinds(host) else {
        return Vec::new();
    };
    let [ox, oy, _, height] = screen.rect;
    let mut out = Vec::new();
    if is_chest_like {
        let storage: Vec<usize> = kinds
            .iter()
            .enumerate()
            .filter_map(|(i, k)| matches!(k, MenuSlotKind::Storage).then_some(i))
            .collect();
        if !storage.is_empty() {
            out.push(([ox + 160.0, oy + 5.0], storage));
        }
    }
    // Player main inventory slots (9..=35), leaving the hotbar (0..=8) untouched.
    let main_inv: Vec<usize> = kinds
        .iter()
        .enumerate()
        .filter_map(|(i, k)| {
            matches!(k, MenuSlotKind::Player(p) if (9..36).contains(p)).then_some(i)
        })
        .collect();
    if !main_inv.is_empty() {
        out.push(([ox + 160.0, oy + height - 95.0], main_inv));
    }
    out
}

pub fn hit_button(pos: [f32; 2], mouse: [f32; 2]) -> bool {
    mouse[0] >= pos[0]
        && mouse[0] < pos[0] + SORT_BUTTON
        && mouse[1] >= pos[1]
        && mouse[1] < pos[1] + SORT_BUTTON
}

/// Draw the sort buttons: a bordered 9x9 square with three descending bars,
/// lighter under the cursor.
pub fn draw(
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    screen: &ScreenView<'_>,
    menu: MenuRef,
) {
    for (pos, _) in buttons(host, screen, menu) {
        let [x, y] = pos;
        let face = if hit_button(pos, screen.mouse) {
            FACE_LIT
        } else {
            FACE
        };
        draw.fill([x, y, SORT_BUTTON, SORT_BUTTON], EDGE);
        draw.fill(
            [x + 1.0, y + 1.0, SORT_BUTTON - 2.0, SORT_BUTTON - 2.0],
            face,
        );
        for (i, w) in [5.0, 4.0, 3.0].into_iter().enumerate() {
            let by = y + 2.0 + 2.0 * i as f32;
            draw.fill([x + 2.0, by, w, 1.0], EDGE);
        }
    }
}

/// Left click on a sort button sorts its slots and returns `true`.
pub fn handle_button_press(
    host: &mut dyn ClientHost,
    screen: &ScreenView<'_>,
    menu: MenuRef,
) -> bool {
    let hit = buttons(host, screen, menu)
        .into_iter()
        .find(|(pos, _)| hit_button(*pos, screen.mouse));
    let Some((_, slots)) = hit else {
        return false;
    };
    sort_slots(host, menu, &slots);
    true
}

/// Sort key pressed (keyboard or mouse button): sorts the section under the
/// cursor, or the first section (container if present, else main inventory)
/// when the cursor is over no sortable slot.
pub fn handle_sort_key(
    host: &mut dyn ClientHost,
    screen: &ScreenView<'_>,
    menu: MenuRef,
    hovered: Option<usize>,
) -> bool {
    let btns = buttons(host, screen, menu);
    let slots = btns
        .iter()
        .find(|(_, slots)| hovered.is_some_and(|h| slots.contains(&h)))
        .or_else(|| btns.first())
        .map(|(_, slots)| slots.clone());
    let Some(slots) = slots else {
        return false;
    };
    sort_slots(host, menu, &slots);
    true
}

/// Effective max stack size for `stack`, respecting any `minecraft:max_stack_size`
/// component override before falling back to `Host::max_stack_size`.
pub fn stack_max_size(host: &dyn ClientHost, stack: &ItemStack) -> u32 {
    if let Some(Tag::Int(n)) = stack.components().and_then(|c| {
        c.as_nbt()
            .get(&mod_api::JavaString::from("minecraft:max_stack_size"))
    }) && *n > 0
    {
        return *n as u32;
    }
    host.max_stack_size(stack.item()).unwrap_or(64)
}

/// Sort `slots` with ordinary left clicks (requires an empty cursor).
pub fn sort_slots(host: &mut dyn ClientHost, menu: MenuRef, slots: &[usize]) {
    if menu.carried(host).flatten().is_some() {
        return;
    }
    let views: Vec<Option<ItemStack>> = slots
        .iter()
        .map(|&s| menu.slot(host, s).flatten())
        .collect();
    if views.iter().all(Option::is_none) {
        return;
    }
    let creative = host.creative_search_items();
    let mut by_item: HashMap<ItemKey, usize> = HashMap::new();
    for (idx, item) in creative.iter().enumerate() {
        by_item.entry(item.item()).or_insert(idx);
    }
    let rank = |s: &ItemStack| -> plan::Rank {
        // Exact component match in creative search tab first, else item's first place.
        let order = creative
            .iter()
            .position(|c| c.is_stackable_with(s))
            .or_else(|| by_item.get(&s.item()).copied())
            .unwrap_or(usize::MAX);
        let name = host
            .hover_name(s)
            .map(|t| host.text_string(&t))
            .unwrap_or_default();
        (order, name)
    };
    let max = |s: &ItemStack| stack_max_size(host, s);
    let clicks = plan::plan(&views, &rank, &max);
    if clicks.is_empty() {
        return;
    }
    let ops: Vec<MenuClick> = clicks
        .into_iter()
        .map(|i| MenuClick::Pickup {
            slot: Some(slots[i]),
            button: MouseButton::Left,
        })
        .collect();
    let _ = menu.click(host, &ops);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chest_like_matches_generic_chests_and_shulker_boxes_only() {
        assert!(chest_like("minecraft:generic_9x3"));
        assert!(chest_like("minecraft:generic_9x6"));
        assert!(chest_like("minecraft:shulker_box"));
        assert!(!chest_like("minecraft:furnace"));
        assert!(!chest_like("minecraft:hopper"));
        assert!(!chest_like("minecraft:crafting"));
        assert!(!chest_like("minecraft:anvil"));
    }

    #[test]
    fn hit_button_checks_9x9_half_open_bounds() {
        assert!(hit_button([160.0, 5.0], [160.0, 5.0]));
        assert!(hit_button([160.0, 5.0], [168.9, 13.9]));
        assert!(!hit_button([160.0, 5.0], [159.9, 5.0]));
        assert!(!hit_button([160.0, 5.0], [169.0, 5.0]));
        assert!(!hit_button([160.0, 5.0], [160.0, 14.0]));
    }
}
