use super::*;
use crate::game::client_side::creative_shift::CREATIVE_SHIFT;
use sunrise_gameplay_common::game::inventory_slots::MOD_MENU_SLOT_BASE;
#[cfg(test)]
use sunrise_gameplay_common::game::inventory_slots::SLOT_POSITIONS;
use sunrise_gameplay_common::game::inventory_slots::container_slot_index;

fn open_container_entity(lp: &crate::game::ClientTurn) -> Option<&BlockEntity> {
    lp.common
        .pl
        .container
        .and_then(|k| lp.common.lv.world.block_entities.get(&k))
}

impl crate::game::ClientGame<'_> {
    pub fn craft_result(&self, lp: &crate::game::ClientTurn) -> Option<ItemStack> {
        // A server's result slot is the server's (`CraftingMenu.slotChangedCraftingGrid`).
        if let Some(r) = &self.client.remote {
            return r.craft_result.clone();
        }
        self.craft_recipe(lp).map(|(_, result)| result)
    }
    /// The quick craft drag in progress, as the menu engine previews it.
    pub(in crate::game) fn drag_view(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> Option<DragView> {
        let (ty, slots) = self.client.inv_drag.clone()?;
        let mut view = None;
        self.menu_session(lp, |menu, env, to_menu| {
            let menu_slots: Option<Vec<usize>> = slots.iter().map(|&g| to_menu(g)).collect();
            let shown = match menu.quick_craft_preview(env, ty, &menu_slots?) {
                Some((shown, left)) => {
                    let slots = slots.iter().copied().zip(shown).collect();
                    DragView {
                        slots,
                        left: Some(left),
                    }
                }
                // A single dragged slot is hidden.
                None => DragView {
                    slots: slots.iter().map(|&g| (g, None)).collect(),
                    left: None,
                },
            };
            view = Some(shown);
            Some(false)
        });
        view
    }
    /// `extractCarriedItem`: the carried stack at the cursor, showing what a
    /// quick craft drag over several slots leaves in hand.
    pub fn draw_carried(&mut self, lp: &mut crate::game::ClientTurn, batch: &mut HudBatch) {
        let Some(mut stack) = lp.common.pl.carried.clone() else {
            return;
        };
        if let Some(left) = self.drag_view(lp).and_then(|d| d.left) {
            if left == 0 {
                return;
            }
            stack.count = left;
        }
        self.draw_item(
            lp,
            batch,
            &stack,
            self.client.cursor.0 - 8.0,
            self.client.cursor.1 - 8.0,
        );
    }
    /// The highlight of the slot under the cursor, for the screens whose
    /// slots all sit in `slot_at`'s grid. `Slot.isHighlightable` is false
    /// for the crafter's result (`NonInteractiveResultSlot`).
    pub(in crate::game) fn draw_hovered_slot_highlight(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
        front: bool,
        ox: f32,
        oy: f32,
    ) {
        let Some(slot) = self.slot_at(lp, batch, self.client.cursor.0, self.client.cursor.1) else {
            return;
        };
        if slot == 309
            && matches!(
                self.container_kind(&lp.common),
                Some(BlockEntity::Crafter(_))
            )
        {
            return;
        }
        let (sx, sy) = self.slot_position(lp, slot);
        self.draw_slot_highlight(batch, front, ox + sx, oy + sy);
    }
    /// True when the inventory painter ran, not a station without its side regions.
    pub(in crate::game) fn draw_inventory(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
    ) -> bool {
        screen_info::begin_container("container");
        if self.draw_station(lp, batch) {
            return false;
        }
        let (ox, oy) = self.inventory_origin(lp, batch);
        {
            let atlas = &self.client.gui.atlas;
            self.render_transparent_background(lp, "inventory", batch);
            let grey = rgba(64, 64, 64, 255);
            let handled = (open_container_entity(lp).is_some()
                && self.draw_native_screen(lp, batch, ox, oy))
                || (matches!(open_container_entity(lp), Some(BlockEntity::Chest(_)))
                    && self.draw_machine_screen(lp, batch, ox, oy));
            if !handled {
                match open_container_entity(lp) {
                    Some(BlockEntity::Chest(_)) => self.draw_chest_screen(lp, batch, ox, oy),
                    Some(BlockEntity::Furnace(f)) => {
                        let (tex, lit_sprite, burn_sprite, key, fallback) = match f.kind {
                            sunrise_level::containers::FurnaceKind::Furnace => (
                                "gui/container/furnace",
                                "container/furnace/lit_progress",
                                "container/furnace/burn_progress",
                                "container.furnace",
                                "Furnace",
                            ),
                            sunrise_level::containers::FurnaceKind::BlastFurnace => (
                                "gui/container/blast_furnace",
                                "container/blast_furnace/lit_progress",
                                "container/blast_furnace/burn_progress",
                                "container.blast_furnace",
                                "Blast Furnace",
                            ),
                            sunrise_level::containers::FurnaceKind::Smoker => (
                                "gui/container/smoker",
                                "container/smoker/lit_progress",
                                "container/smoker/burn_progress",
                                "container.smoker",
                                "Smoker",
                            ),
                        };
                        batch.sprite_region(atlas, tex, [ox, oy, 176.0, 166.0], 256.0, 256.0);
                        self.draw_screen_phase(
                            lp,
                            batch,
                            sunrise_client::screen_draw::RenderPhase::Background,
                        );
                        // A server's furnace menu has the title it was given.
                        let title =
                            self.remote_menu_title().unwrap_or_else(|| {
                                sunrise_game_data::text::Text::literal(self.container_title(
                                    lp,
                                    self.translate_with_fallback(key, fallback),
                                ))
                                .resolve_legacy()
                            });
                        screen_info::name_container(|| title.plain());
                        let tw = atlas.font.width_text(&title);
                        batch.text_styled(
                            atlas,
                            &title,
                            ox + (176.0 - tw) / 2.0,
                            oy + 6.0,
                            grey,
                            false,
                        );
                        let inventory =
                            self.translate_with_fallback("container.inventory", "Inventory");
                        batch.text(atlas, &inventory, ox + 8.0, oy + 72.0, grey, false);
                        if let Some(BlockEntity::Furnace(f)) = open_container_entity(lp) {
                            if f.lit_remaining > 0 {
                                // AbstractFurnaceScreen: flame height ceil(lit * 13) + 1.
                                let total = if f.lit_total == 0 { 200 } else { f.lit_total };
                                let lit = (f.lit_remaining as f32 / total as f32).clamp(0.0, 1.0);
                                let h = (lit * 13.0).ceil() + 1.0;
                                batch.sprite_sub(
                                    atlas,
                                    lit_sprite,
                                    [14.0, 14.0],
                                    [0.0, 14.0 - h, 14.0, h],
                                    [ox + 56.0, oy + 36.0 + 14.0 - h],
                                );
                            }
                            if f.cooking_timer > 0 && f.cooking_total > 0 {
                                let burn = (f.cooking_timer as f32 / f.cooking_total as f32)
                                    .clamp(0.0, 1.0);
                                let w = (burn * 24.0).ceil();
                                batch.sprite_sub(
                                    atlas,
                                    burn_sprite,
                                    [24.0, 16.0],
                                    [0.0, 0.0, w, 16.0],
                                    [ox + 79.0, oy + 34.0],
                                );
                            }
                        }
                    }
                    Some(BlockEntity::Brewing(_)) => {}
                    Some(BlockEntity::Crafter(_)) => self.draw_crafter_screen(lp, batch, ox, oy),
                    Some(
                        BlockEntity::Sign(_)
                        | BlockEntity::Jukebox(_)
                        | BlockEntity::Beacon(_)
                        | BlockEntity::Lectern(_)
                        | BlockEntity::Sculk(_)
                        | BlockEntity::Banner(_)
                        | BlockEntity::CopperGolemStatue(_)
                        | BlockEntity::CreakingHeart(_)
                        | BlockEntity::Spawner(_)
                        | BlockEntity::TrialSpawner(_)
                        | BlockEntity::Vault(_)
                        | BlockEntity::Beehive(_)
                        | BlockEntity::CommandBlock(_)
                        | BlockEntity::EndGateway(_)
                        | BlockEntity::Skull(_)
                        | BlockEntity::DaylightDetector
                        | BlockEntity::Bell
                        | BlockEntity::Conduit(_)
                        | BlockEntity::EndPortal
                        | BlockEntity::EnchantingTable
                        | BlockEntity::Campfire(_)
                        | BlockEntity::ChiseledBookshelf(_)
                        | BlockEntity::Brushable(_)
                        | BlockEntity::Shelf(_)
                        | BlockEntity::Mod(_)
                        | BlockEntity::PotentSulfur(_)
                        | BlockEntity::StructureBlock(_)
                        | BlockEntity::JigsawBlock(_)
                        | BlockEntity::TestBlock(_)
                        | BlockEntity::TestInstanceBlock(_),
                    ) => self.draw_screen_phase(
                        lp,
                        batch,
                        sunrise_client::screen_draw::RenderPhase::Background,
                    ),
                    None if self.mount_active() => self.draw_mount_background(lp, batch, ox, oy),
                    None => {
                        let texture = if lp.common.pl.craft_size == 3 {
                            "gui/container/crafting_table"
                        } else {
                            "gui/container/inventory"
                        };
                        batch.sprite_region(atlas, texture, [ox, oy, 176.0, 166.0], 256.0, 256.0);
                        self.draw_screen_phase(
                            lp,
                            batch,
                            sunrise_client::screen_draw::RenderPhase::Background,
                        );
                        let title = self.translate_with_fallback("container.crafting", "Crafting");
                        screen_info::name_container(|| title.clone());
                        let tx = if lp.common.pl.craft_size == 3 {
                            29.0
                        } else {
                            97.0
                        };
                        batch.text(atlas, &title, ox + tx, oy + 6.0, grey, false);
                        if lp.common.pl.craft_size == 3 {
                            let inventory =
                                self.translate_with_fallback("container.inventory", "Inventory");
                            batch.text(atlas, &inventory, ox + 8.0, oy + 72.0, grey, false);
                        }
                    }
                }
            }
        }
        if lp.common.pl.container.is_none() && lp.common.pl.craft_size != 3 && !self.mount_active()
        {
            self.draw_inventory_player(lp, batch, ox, oy);
        }
        self.draw_hovered_slot_highlight(lp, batch, false, ox, oy);
        self.draw_inventory_slots(lp, batch, ox, oy);
        self.draw_hovered_slot_highlight(lp, batch, true, ox, oy);
        let book_tip = self.draw_recipe_book(lp, batch);
        let effect_tip = if lp.common.pl.container.is_none()
            && lp.common.pl.craft_size == 2
            && !self.mount_active()
        {
            self.draw_inventory_effects(lp, batch, (ox, oy), 176)
        } else {
            None
        };
        let browser_tip = self.draw_mod_browser(lp, batch);
        self.draw_screen_phase(
            lp,
            batch,
            sunrise_client::screen_draw::RenderPhase::Foreground,
        );
        if let Some(lines) = book_tip {
            self.draw_tooltip_lines(
                lp,
                batch,
                &lines,
                self.client.cursor.0,
                self.client.cursor.1,
            );
        }
        self.draw_carried(lp, batch);
        self.draw_slot_tooltip(lp, batch);
        self.draw_native_screen_tooltip(lp, batch);
        if let Some(lines) = effect_tip {
            self.draw_tooltip_lines(
                lp,
                batch,
                &lines,
                self.client.cursor.0,
                self.client.cursor.1,
            );
        }
        if let Some(tooltip) = browser_tip {
            self.draw_mod_browser_tooltip(lp, batch, tooltip);
        }
        true
    }
    pub(in crate::game) fn draw_inventory_slots(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        ox: f32,
        oy: f32,
    ) {
        let drag = self.drag_view(lp);
        for i in self.slots(lp) {
            let (sx, sy) = self.slot_position(lp, i);
            if i == 504 && lp.common.pl.offhand.is_none() {
                sunrise_client::ui::nine_slice(
                    batch,
                    &self.client.gui.atlas,
                    "container/slot/shield",
                    ox + sx,
                    oy + sy,
                    16.0,
                    16.0,
                    u32::MAX,
                );
            }
            if (500..504).contains(&i) && lp.common.pl.armor[i - 500].is_none() {
                let icon = ["helmet", "chestplate", "leggings", "boots"][i - 500];
                sunrise_client::ui::nine_slice(
                    batch,
                    &self.client.gui.atlas,
                    &format!("container/slot/{icon}"),
                    ox + sx,
                    oy + sy,
                    16.0,
                    16.0,
                    u32::MAX,
                );
            }
            let stack = self.slot_view(lp, i);
            self.draw_slot_item(lp, batch, drag.as_ref(), i, &stack, ox + sx, oy + sy);
        }
    }
    pub(in crate::game) fn draw_item(
        &self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        stack: &ItemStack,
        x: f32,
        y: f32,
    ) {
        // `GuiGraphics.renderItem`: the resolved item model (tints, foil and
        // special renderers included), then the decorations.
        self.draw_item_model(lp, batch, stack, x, y, 0);
        self.draw_item_decorations(lp, batch, stack, x, y, None);
    }
    /// `GuiGraphicsExtractor.itemDecorations`: the count (or `count_text`)
    /// and damage bar.
    pub(in crate::game) fn draw_item_decorations(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
        stack: &ItemStack,
        x: f32,
        y: f32,
        count_text: Option<&str>,
    ) {
        self.draw_vanilla_item_decorations(lp, batch, stack, x, y, count_text);
        if !sunrise_client::widgets::is_collecting_widgets() {
            let hook = mod_api::HookId::ItemDecorations;
            if mod_api::__private::has_part_hook(hook) || mod_api::__private::listened(hook) {
                // The ordinary inventory, hotbar and tooltip paths draw in screen GUI units.
                self.draw_item_decorator(lp, batch, stack, x, y);
            }
        }
    }

    /// Draws the standard suffix before a scoped caller lends its canvas to a decorator.
    pub(in crate::game) fn draw_vanilla_item_decorations(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
        stack: &ItemStack,
        x: f32,
        y: f32,
        count_text: Option<&str>,
    ) {
        // GuiGraphicsExtractor.itemDecorations, laid out at the origin and
        // moved to (x, y): the damage bar, the cooldown shade and the count.
        let items = self.items();
        let info = items.get(&stack.item);
        let mut bar = sunrise_items::properties::stack_bar(items, stack, info)
            .map(|bar| (bar.width, bar.color));
        // Client-only: a mod may replace or hide the bar vanilla just chose.
        if !sunrise_client::widgets::is_collecting_widgets()
            && (mod_api::__private::has_part_hook(mod_api::HookId::ItemBar)
                || mod_api::__private::listened(mod_api::HookId::ItemBar))
        {
            self.native_item_bar(lp, stack, &mut bar);
        }
        let cooldown = if lp.common.pl.cooldowns.is_empty() {
            0.0
        } else {
            let group =
                sunrise_items::cooldowns::group(stack, info.and_then(|i| i.use_cooldown.as_ref()));
            let partial = self.common.clock.fraction() as f32;
            lp.common.pl.cooldowns.percent(&group, partial)
        };
        let no_count = matches!(count_text, Some("")) || (count_text.is_none() && stack.count <= 1);
        if bar.is_none() && cooldown <= 0.0 && no_count {
            return;
        }
        let decorations = hud_overlays::ItemDecorations {
            count: stack.count,
            count_text,
            bar,
            cooldown,
        };
        hud_overlays::paint_item_decorations(batch, &self.client.gui.atlas, [x, y], &decorations);
    }
    /// `AbstractContainerScreen.extractSlotHighlightBack` and
    /// `AbstractContainerScreen.extractSlotHighlightFront`: the 24 x 24
    /// `container/slot_highlight_back` sprite behind the slot at `x`, `y` (its
    /// 16 x 16 item box), the `_front` one over its item.
    pub(in crate::game) fn draw_slot_highlight(
        &self,
        batch: &mut HudBatch,
        front: bool,
        x: f32,
        y: f32,
    ) {
        let sprite = if front {
            "container/slot_highlight_front"
        } else {
            "container/slot_highlight_back"
        };
        sunrise_client::ui::nine_slice(
            batch,
            &self.client.gui.atlas,
            sprite,
            x - 4.0,
            y - 4.0,
            24.0,
            24.0,
            u32::MAX,
        );
    }
    /// `extractSlot` of slot `slot` holding `stack` at (x, y): during a quick
    /// craft drag a dragged slot shows what it would hold over a white
    /// highlight (its count yellow when the slot caps it), and hides while
    /// it is the drag's only slot.
    pub(in crate::game) fn draw_slot_item(
        &self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        drag: Option<&DragView>,
        slot: usize,
        stack: &Option<ItemStack>,
        x: f32,
        y: f32,
    ) {
        let carried;
        let (stack, capped) = match drag.and_then(|d| d.slots.get(&slot)) {
            Some(None) => return,
            Some(Some((count, capped))) => {
                batch.fill(
                    &self.client.gui.atlas,
                    x,
                    y,
                    16.0,
                    16.0,
                    rgba(255, 255, 255, 128),
                );
                carried = lp
                    .common
                    .pl
                    .carried
                    .clone()
                    .map(|c| ItemStack { count: *count, ..c });
                (carried.as_ref(), *capped)
            }
            None => (stack.as_ref(), false),
        };
        if let Some(stack) = stack {
            self.draw_item_model(lp, batch, stack, x, y, 0);
            let mut count = [0; 13];
            let text = if capped {
                Some(hud_overlays::item_count_text(stack.count, true, &mut count))
            } else {
                None
            };
            self.draw_item_decorations(lp, batch, stack, x, y, text);
        } else if let Some(icon) =
            container_slot_index(slot).and_then(|slot| self.native_screen_slot_icon(lp, slot))
            && let Some(rect) = self.client.gui.atlas.gui_sprite_or_missing(icon)
        {
            batch.rect_uv(x, y, 16.0, 16.0, rect, 0xFFFF_FFFF);
        }
    }
    /// The slot a pointer over every one of `hits` (in `slots` order) takes:
    /// the first. A mod screen's slots overlap by menu index, the container
    /// first, then the main inventory, then the hotbar, as the menu lists
    /// them, so the lowest index wins.
    pub(in crate::game) fn first_hovered(
        &self,
        lp: &crate::game::ClientTurn,
        mut hits: impl Iterator<Item = usize>,
    ) -> Option<usize> {
        if !self.native_screen_shown(lp) {
            return hits.next();
        }
        hits.min_by_key(|&slot| {
            if let Some(idx) = container_slot_index(slot) {
                idx
            } else if (9..36).contains(&slot) {
                MOD_MENU_SLOT_BASE + slot
            } else {
                MOD_MENU_SLOT_BASE + 1000 + slot
            }
        })
    }
    /// The open container screen's player-inventory origin (`getXOrigin`/
    /// `getYOrigin`): the build's, or the frame's own arithmetic with no
    /// build yet.
    pub fn inventory_origin(&self, lp: &crate::game::ClientTurn, batch: &HudBatch) -> (f32, f32) {
        self.inventory_origin_in(lp, batch.size())
    }

    #[inline(always)]
    pub fn inventory_origin_in(&self, lp: &crate::game::ClientTurn, gui: (f32, f32)) -> (f32, f32) {
        match self.built_container_in(gui) {
            Some(layout) => layout.origin,
            None => self.inventory_origin_unbuilt_in(lp, gui),
        }
    }
    /// Recompute the origin when no build holds this size, including the book shift and signed mod offset.
    #[allow(dead_code)]
    pub(in crate::game) fn inventory_origin_unbuilt(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &HudBatch,
    ) -> (f32, f32) {
        self.inventory_origin_unbuilt_in(lp, batch.size())
    }

    #[inline(always)]
    pub(in crate::game) fn inventory_origin_unbuilt_in(
        &self,
        lp: &crate::game::ClientTurn,
        gui: (f32, f32),
    ) -> (f32, f32) {
        if self.client.screen == Screen::Creative {
            return Self::creative_origin_in(gui);
        }
        let width = self.native_screen_width(lp).unwrap_or(176.0);
        let (x, y) =
            sunrise_client::window::centered_gui_origin(gui, width, self.screen_height(lp));
        let x = x + self.recipe_book_shift(lp, gui.0) + self.screen_room_offset_in(lp, gui);
        (x, y)
    }
    /// Whether a quick craft drag takes `slot`
    /// (`shouldAddSlotToQuickCraft`); screens the menu engine doesn't
    /// model take every slot.
    pub(in crate::game) fn quick_craft_accepts(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        slot: usize,
        ty: i32,
        dragged: usize,
    ) -> bool {
        let mut accepts = true;
        self.menu_session(lp, |menu, env, to_menu| {
            accepts = to_menu(slot).is_some_and(|s| menu.quick_craft_accepts(env, s, ty, dragged));
            Some(false)
        });
        accepts
    }
    /// The slot under the cursor (`AbstractContainerScreen.getHoveredSlot`),
    /// from the build's slot boxes rather than a fresh grid, so the hit test
    /// is the one the frame draws with. None while the recipe book covers the
    /// menu in a narrow window (`AbstractRecipeBookScreen.isHovering`).
    pub fn slot_at(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &HudBatch,
        x: f32,
        y: f32,
    ) -> Option<usize> {
        self.slot_at_in(lp, batch.size(), x, y)
    }

    #[inline(always)]
    pub fn slot_at_in(
        &self,
        lp: &crate::game::ClientTurn,
        gui: (f32, f32),
        x: f32,
        y: f32,
    ) -> Option<usize> {
        if self.book_covers_menu(lp, gui.0) {
            return None;
        }
        match self.built_container_in(gui) {
            Some(layout) => self.first_hovered(
                lp,
                layout
                    .slots
                    .iter()
                    .filter(|(_, r)| {
                        // AbstractContainerScreen.isHovering: the 16x16 slot
                        // grows by one pixel on every side, so the gaps
                        // between slots still hover one.
                        x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3]
                    })
                    .map(|&(slot, _)| slot),
            ),
            None => self.slot_at_unbuilt_in(lp, gui, x, y),
        }
    }
    /// `slot_at` from the game's state alone, without a build.
    #[allow(dead_code)]
    pub(in crate::game) fn slot_at_unbuilt(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &HudBatch,
        x: f32,
        y: f32,
    ) -> Option<usize> {
        self.slot_at_unbuilt_in(lp, batch.size(), x, y)
    }

    #[inline(always)]
    pub(in crate::game) fn slot_at_unbuilt_in(
        &self,
        lp: &crate::game::ClientTurn,
        gui: (f32, f32),
        x: f32,
        y: f32,
    ) -> Option<usize> {
        let (ox, oy) = self.inventory_origin_unbuilt_in(lp, gui);
        let hits = self.slots(lp).into_iter().filter(|&i| {
            let (sx, sy) = self.slot_position(lp, i);
            // AbstractContainerScreen.isHovering: the 16x16 slot grows by one
            // pixel on every side, so the gaps between slots still hover one.
            x >= ox + sx - 1.0 && x < ox + sx + 17.0 && y >= oy + sy - 1.0 && y < oy + sy + 17.0
        });
        self.first_hovered(lp, hits)
    }
    /// How many slots `slots` lists, counted without building the list: the
    /// screen render hook asks once a frame and must not allocate. Same
    /// branches in the same order, so the two stay in step.
    pub fn slot_count(&self, lp: &crate::game::ClientTurn) -> usize {
        if self.creative_inventory_open() {
            let craft = if self.client.bedrock_items.is_some() {
                BEDROCK_CRAFT.len()
            } else {
                0
            };
            return Creative::inventory_slots().count() + craft;
        }
        if self.creative_tab_open() {
            if CREATIVE_SHIFT.get() != 0.0 {
                return Creative::six_row_slots().count();
            }
            return Creative::tab_slots().count();
        }
        if let Some(n) = self
            .station_slot_count(lp)
            .or_else(|| self.mount_slot_count())
        {
            return n;
        }
        let inventory = 36;
        if let Some(screen) = self.shown_native_screen(lp) {
            return screen.visible_slots().count();
        }
        let container = match self.common.container_kind(&lp.common) {
            Some(BlockEntity::Chest(_)) => self.common.open_container_size(&lp.common),
            Some(BlockEntity::Furnace(_)) => 3,
            Some(BlockEntity::Brewing(_)) => 5,
            Some(BlockEntity::Crafter(_)) => 10,
            Some(
                BlockEntity::Sign(_)
                | BlockEntity::Jukebox(_)
                | BlockEntity::Beacon(_)
                | BlockEntity::Lectern(_)
                | BlockEntity::Sculk(_)
                | BlockEntity::Banner(_)
                | BlockEntity::CopperGolemStatue(_)
                | BlockEntity::CreakingHeart(_)
                | BlockEntity::Spawner(_)
                | BlockEntity::TrialSpawner(_)
                | BlockEntity::Vault(_)
                | BlockEntity::Beehive(_)
                | BlockEntity::CommandBlock(_)
                | BlockEntity::EndGateway(_)
                | BlockEntity::Skull(_)
                | BlockEntity::DaylightDetector
                | BlockEntity::Bell
                | BlockEntity::Conduit(_)
                | BlockEntity::EndPortal
                | BlockEntity::EnchantingTable
                | BlockEntity::Campfire(_)
                | BlockEntity::ChiseledBookshelf(_)
                | BlockEntity::Brushable(_)
                | BlockEntity::Shelf(_)
                | BlockEntity::Mod(_)
                | BlockEntity::PotentSulfur(_)
                | BlockEntity::StructureBlock(_)
                | BlockEntity::JigsawBlock(_)
                | BlockEntity::TestBlock(_)
                | BlockEntity::TestInstanceBlock(_),
            ) => 0,
            None => {
                lp.common.pl.craft_size * lp.common.pl.craft_size
                    + 1
                    + if lp.common.pl.craft_size == 2 { 5 } else { 0 }
            }
        };
        inventory + container
    }
    pub fn slot_mut<'a>(
        &'a mut self,
        lp: &'a mut crate::game::ClientTurn,
        i: usize,
    ) -> &'a mut Option<ItemStack> {
        if i >= MOD_MENU_SLOT_BASE && !self.is_mount_chest_slot(i) {
            return self.container_slot_mut(lp, i - MOD_MENU_SLOT_BASE);
        }
        if i >= sunrise_gameplay_common::mount_rules::SADDLE {
            return self.mount_slot_mut(i);
        }
        if i >= stations::INPUT {
            return self.station_slot_mut(lp, i);
        }
        if (500..504).contains(&i) {
            return &mut lp.common.pl.armor[i - 500];
        }
        if i == 504 {
            return &mut lp.common.pl.offhand;
        }
        if i >= 300 {
            return self.container_slot_mut(lp, i - 300);
        }
        if (100..109).contains(&i) {
            &mut lp.common.pl.craft_grid[i - 100]
        } else {
            &mut lp.common.pl.inventory[i]
        }
    }
    /// InventoryMenu / CraftingMenu slot layouts.
    pub fn slot_position(&self, lp: &crate::game::ClientTurn, i: usize) -> (f32, f32) {
        #[cfg(test)]
        SLOT_POSITIONS.with(|count| count.set(count.get() + 1));
        if self.creative_inventory_open()
            && let Some(position) = Creative::inventory_slot_position(i).or_else(|| {
                self.client
                    .bedrock_items
                    .and_then(|_| Creative::bedrock_craft_position(i))
            })
        {
            return position;
        }
        if self.creative_tab_open()
            && let Some(position) = Creative::tab_slot_position(i)
        {
            return position;
        }
        if let Some(p) = self
            .station_slot_position(lp, i)
            .or_else(|| {
                sunrise_gameplay_common::game::CommonGame::stock_machine_slot(
                    self.machine_slot_position(lp, i),
                    self.native_screen_shown(lp),
                )
            })
            .or_else(|| self.crafter_slot_position(lp, i))
            .or_else(|| self.mount_slot_position(i))
        {
            return p;
        }
        let table = lp.common.pl.craft_size == 3;
        // ContainerScreen (3 rows) shifts the player inventory down by one pixel.
        // ChestMenu: the inventory sits `18 * (rows - 3) + 1` lower than the
        // 3-row layout of the other menus.
        let shift = match (self.chest_rows(lp), self.native_screen_inventory_y(lp)) {
            (_, Some(y)) => y - 84.0,
            (Some(rows), None) => 1.0 + (rows as f32 - 3.0) * 18.0,
            (None, None) => 0.0,
        };
        let inventory_x = self.native_screen_inventory_x(lp).unwrap_or(8.0);
        match i {
            // A mod screen's committed move of a player slot, else the grid below.
            0..36 if let Some(p) = self.native_screen_player_slot(lp, i) => p,
            0..9 => (inventory_x + i as f32 * 18.0, 142.0 + shift),
            9..36 => (
                inventory_x + ((i - 9) % 9) as f32 * 18.0,
                84.0 + shift + ((i - 9) / 9) as f32 * 18.0,
            ),
            // A mod screen's armour and off hand (`player_equipment`).
            500..505 if let Some(p) = self.native_screen_equipment_slot(lp, i) => p,
            500..504 => (8.0, 8.0 + (i - 500) as f32 * 18.0),
            // InventoryMenu: the shield slot.
            504 => (77.0, 62.0),
            i if let Some(idx) = container_slot_index(i)
                && let Some(p) = self.native_screen_slot(lp, idx) =>
            {
                p
            }
            i if let Some(idx) = container_slot_index(i) => {
                match self.common.container_kind(&lp.common) {
                    Some(BlockEntity::Furnace(_)) => {
                        [(56.0, 17.0), (56.0, 53.0), (116.0, 35.0)][idx.min(2)]
                    }
                    _ => (
                        8.0 + (idx % 9) as f32 * 18.0,
                        18.0 + (idx / 9) as f32 * 18.0,
                    ),
                }
            }
            200 => {
                if table {
                    (124.0, 35.0)
                } else {
                    (154.0, 28.0)
                }
            }
            _ => {
                let g = i - 100;
                let (r, c) = (g / lp.common.pl.craft_size, g % lp.common.pl.craft_size);
                if table {
                    (30.0 + c as f32 * 18.0, 17.0 + r as f32 * 18.0)
                } else {
                    (98.0 + c as f32 * 18.0, 18.0 + r as f32 * 18.0)
                }
            }
        }
    }
    /// What a slot shows: the crafting result slots are computed.
    pub fn slot_view(&self, lp: &crate::game::ClientTurn, i: usize) -> Option<ItemStack> {
        match i {
            200 => self.craft_result(lp),
            309 if matches!(
                self.container_kind(&lp.common),
                Some(BlockEntity::Crafter(_))
            ) =>
            {
                self.crafter_result(lp)
            }
            i if i >= MOD_MENU_SLOT_BASE && !self.is_mount_chest_slot(i) => {
                self.container_slot(lp, i - MOD_MENU_SLOT_BASE).clone()
            }
            i if i >= sunrise_gameplay_common::mount_rules::SADDLE => self.mount_slot(i).clone(),
            i if i >= stations::INPUT => self.station_slot(lp, i).clone(),
            500..=503 => lp.common.pl.armor[i - 500].clone(),
            504 => lp.common.pl.offhand.clone(),
            i if i >= 300 => self.container_slot(lp, i - 300).clone(),
            100..=108 => lp.common.pl.craft_grid[i - 100].clone(),
            _ => lp.common.pl.inventory[i].clone(),
        }
    }
    /// 300.. are the open container's slots.
    pub fn slots(&self, lp: &crate::game::ClientTurn) -> Vec<usize> {
        if self.creative_inventory_open() {
            let mut v: Vec<usize> = Creative::inventory_slots().collect();
            if self.client.bedrock_items.is_some() {
                v.extend(BEDROCK_CRAFT);
            }
            return v;
        }
        if self.creative_tab_open() {
            if CREATIVE_SHIFT.get() != 0.0 {
                return Creative::six_row_slots().collect();
            }
            return Creative::tab_slots().collect();
        }
        if let Some(v) = self.station_slots(lp).or_else(|| self.mount_slots()) {
            return v;
        }
        if let Some(screen) = self.shown_native_screen(lp) {
            return screen.visible_slots().collect();
        }
        let mut v: Vec<usize> = (0..36).collect();
        match self.common.container_kind(&lp.common) {
            Some(BlockEntity::Chest(_)) => {
                v.extend((0..self.common.open_container_size(&lp.common)).map(|i| 300 + i))
            }
            Some(BlockEntity::Furnace(_)) => v.extend(300..303),
            Some(BlockEntity::Brewing(_)) => v.extend(300..305),
            Some(BlockEntity::Crafter(_)) => v.extend(300..310),
            Some(
                BlockEntity::Sign(_)
                | BlockEntity::Jukebox(_)
                | BlockEntity::Beacon(_)
                | BlockEntity::Lectern(_)
                | BlockEntity::Sculk(_)
                | BlockEntity::Banner(_)
                | BlockEntity::CopperGolemStatue(_)
                | BlockEntity::CreakingHeart(_)
                | BlockEntity::Spawner(_)
                | BlockEntity::TrialSpawner(_)
                | BlockEntity::Vault(_)
                | BlockEntity::Beehive(_)
                | BlockEntity::CommandBlock(_)
                | BlockEntity::EndGateway(_)
                | BlockEntity::Skull(_)
                | BlockEntity::DaylightDetector
                | BlockEntity::Bell
                | BlockEntity::Conduit(_)
                | BlockEntity::EndPortal
                | BlockEntity::EnchantingTable
                | BlockEntity::Campfire(_)
                | BlockEntity::ChiseledBookshelf(_)
                | BlockEntity::Brushable(_)
                | BlockEntity::Shelf(_)
                | BlockEntity::Mod(_)
                | BlockEntity::PotentSulfur(_)
                | BlockEntity::StructureBlock(_)
                | BlockEntity::JigsawBlock(_)
                | BlockEntity::TestBlock(_)
                | BlockEntity::TestInstanceBlock(_),
            ) => {}
            None => {
                v.extend((0..lp.common.pl.craft_size * lp.common.pl.craft_size).map(|i| 100 + i));
                v.push(200);
                if lp.common.pl.craft_size == 2 {
                    v.extend(500..505);
                }
            }
        }
        v
    }
}

#[cfg(test)]
mod plain_stack_decorations_tests {
    use super::*;
    use crate::game::native_entity_refs::tests::{
        fixture_root, run_fresh_cases, with_game_role_client,
    };
    use sunrise_gameplay_common::game::execution_role::ExecutionRole;

    #[test]
    #[ignore = "daily"]
    fn plain_stack_decorations_fast_path_skips_only_plain_and_keeps_count_damage_cooldown() {
        if run_fresh_cases(
            "game::client_side::inventory_slots_client::plain_stack_decorations_tests::plain_stack_decorations_fast_path_skips_only_plain_and_keeps_count_damage_cooldown",
            "SUNRISE_TEST_PLAIN_STACK_DECORATIONS_CHILD",
            &["decorations"],
        ) {
            return;
        }
        with_game_role_client(fixture_root(), ExecutionRole::Client, |g| {
            g.with_here(|g, lp| {
                let plain = ItemStack::new("minecraft:stone", 1);

                // Plain stack with count 1 and no count_text (or empty count_text): 0 vertices.
                let mut batch = HudBatch::scratch([320, 240]);
                g.draw_vanilla_item_decorations(lp, &mut batch, &plain, 16.0, 24.0, None);
                assert!(batch.vertices.is_empty());
                g.draw_vanilla_item_decorations(lp, &mut batch, &plain, 16.0, 24.0, Some(""));
                assert!(batch.vertices.is_empty());

                // Non-unit count still renders count glyphs.
                let stacked = ItemStack::new("minecraft:stone", 12);
                g.draw_vanilla_item_decorations(lp, &mut batch, &stacked, 16.0, 24.0, None);
                assert!(!batch.vertices.is_empty(), "count > 1 must still draw");

                // Damaged tool still renders durability bar.
                batch.vertices.clear();
                let mut damaged = ItemStack::new("minecraft:diamond_pickaxe", 1);
                damaged.damage = 10;
                g.draw_vanilla_item_decorations(lp, &mut batch, &damaged, 16.0, 24.0, Some(""));
                assert!(!batch.vertices.is_empty(), "damage > 0 must still draw bar");

                // Active cooldown still renders cooldown overlay on an otherwise plain stack.
                batch.vertices.clear();
                lp.common.pl.cooldowns.add(Arc::from("minecraft:stone"), 40);
                g.draw_vanilla_item_decorations(lp, &mut batch, &plain, 16.0, 24.0, Some(""));
                assert!(
                    !batch.vertices.is_empty(),
                    "active cooldown must bypass plain-stack fast path"
                );

                // Production composition (S6 + crossing CoW mutation): draw a component stack via
                // `GameDrawContext::item_stack`, clone it, mutate via set/remove/clear components,
                // and verify the rendered vertices update.
                use mod_api::DrawContext as _;
                use sunrise_core::nbt::{Compound, JavaString, Tag};
                let potion_key = mod_api::__private::item_key("minecraft:potion").unwrap();
                let mut api_potion = mod_api::ItemStack::new(potion_key, 1).unwrap();
                let mut pc_red = Compound::new();
                pc_red.insert(
                    JavaString::from("potion"),
                    Tag::String("minecraft:healing".into()),
                );
                pc_red.insert(JavaString::from("custom_color"), Tag::Int(0x00FF_0000));
                let mut patch_red = Compound::new();
                patch_red.insert(
                    JavaString::from("minecraft:potion_contents"),
                    Tag::Compound(pc_red),
                );
                api_potion.set_components(patch_red).unwrap();

                let draw_api = |s: &mod_api::ItemStack| -> Vec<u8> {
                    let mut b = HudBatch::scratch([320, 240]);
                    b.scale = 2.0;
                    let mut ctx = crate::game::host::draw::GameDrawContext {
                        game: g,
                        surface: &mut b,
                        clip: None,
                        tooltip_font: None,
                        lp: &*lp,
                    };
                    assert!(ctx.item_stack(s, [16.0, 24.0], 16.0));
                    drop(ctx);
                    bytemuck::cast_slice::<_, u8>(&b.vertices).to_vec()
                };

                let v_red = draw_api(&api_potion);
                assert!(!v_red.is_empty());
                let v_clone = draw_api(&api_potion.clone());
                assert_eq!(
                    v_red, v_clone,
                    "cloned stack must produce identical vertices"
                );

                // Mutate via set_components (blue custom_color) -> must miss and draw blue.
                let mut pc_blue = Compound::new();
                pc_blue.insert(
                    JavaString::from("potion"),
                    Tag::String("minecraft:healing".into()),
                );
                pc_blue.insert(JavaString::from("custom_color"), Tag::Int(0x0000_00FF));
                let mut patch_blue = Compound::new();
                patch_blue.insert(
                    JavaString::from("minecraft:potion_contents"),
                    Tag::Compound(pc_blue),
                );
                api_potion.set_components(patch_blue).unwrap();
                let v_blue = draw_api(&api_potion);
                assert_ne!(
                    v_red, v_blue,
                    "mutated stack via set_components must draw new color"
                );

                // Mutate via clearing components -> must draw default potion.
                api_potion.set_components(Compound::new()).unwrap();
                let v_clear = draw_api(&api_potion);
                assert_ne!(
                    v_blue, v_clear,
                    "clearing components must draw default potion"
                );
            })
        });
    }

    #[test]
    fn scale_since_at_one_is_not_a_bitwise_identity() {
        let mut exact = HudBatch::scratch([320, 240]);
        let mut scaled_by_one = HudBatch::scratch([320, 240]);
        let mut scaled_by_two = HudBatch::scratch([320, 240]);

        for b in [&mut exact, &mut scaled_by_one] {
            b.quad(
                [[0.3, 0.3], [1.6, 0.3], [1.6, 1.6], [0.3, 1.6]],
                [[0.0, 0.0]; 4],
                0xFFFF_FFFF,
            );
        }
        scaled_by_two.quad(
            [[10.0, 20.0], [26.0, 20.0], [26.0, 36.0], [10.0, 36.0]],
            [[0.0, 0.0]; 4],
            0xFFFF_FFFF,
        );
        // `scale_since` at factor 1.0 subtracts and re-adds the pivot in `f32`, which drifts
        // by 1 ULP at `(0.3, 1.6)` (`0.3 + (1.6 - 0.3) * 1.0 == 1.5999999 != 1.6`).
        scaled_by_one.scale_since(0, 0.3, 0.3, 1.0, 1.0);
        scaled_by_two.scale_since(0, 10.0, 20.0, 2.0, 2.0);

        assert_eq!(exact.vertices[0].pos, [0.3, 0.3]);
        assert_eq!(exact.vertices[2].pos, [1.6, 1.6]);
        assert_ne!(
            exact.vertices[2].pos[0].to_bits(),
            scaled_by_one.vertices[2].pos[0].to_bits(),
            "scale_since at 1.0 is not a bitwise identity, justifying the size == 16.0 skip"
        );
        assert_eq!(scaled_by_two.vertices[0].pos, [10.0, 20.0]);
        assert_eq!(scaled_by_two.vertices[2].pos, [42.0, 52.0]);
    }

    #[test]
    fn plain_stack_inherits_prototype_damage_and_bundle_contents_for_item_bar() {
        let root =
            std::env::temp_dir().join(format!("sunrise-proto-bar-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("items.json"),
            r#"{
                "minecraft:stone": {"minecraft:max_stack_size": 64},
                "test:proto_damaged": {"minecraft:max_stack_size": 1, "minecraft:max_damage": 100, "minecraft:damage": 25},
                "minecraft:bundle": {"minecraft:max_stack_size": 1, "minecraft:bundle_contents": [{"id": "minecraft:stone", "count": 16}]}
            }"#,
        )
        .unwrap();
        let defaults = sunrise_world::item_defaults::read(&root).unwrap();
        let items = sunrise_items::items::Items::catalog(
            &root,
            &sunrise_world::loot::PackOverlay::NONE,
            &defaults,
        )
        .unwrap();
        let _ = std::fs::remove_dir_all(&root);

        // Plain stack (`damage == 0`, `extra == None`) whose prototype carries damage 25/100:
        // vanilla width = round(13 - 25 * 13 / 100) = 10.
        let plain_damaged = ItemStack::new("test:proto_damaged", 1);
        assert_eq!(plain_damaged.damage, 0);
        assert!(plain_damaged.extra.is_none());
        let dmg_bar = sunrise_items::properties::stack_bar(
            &items,
            &plain_damaged,
            items.get("test:proto_damaged"),
        )
        .expect("plain stack must inherit prototype damage for item bar");
        assert_eq!(dmg_bar.width, 10);

        // Plain stack (`damage == 0`, `extra == None`) whose prototype carries 16/64 stone:
        // vanilla bundle width = 1 + floor(12 * 16 / 64) = 4.
        let plain_bundle = ItemStack::new("minecraft:bundle", 1);
        assert_eq!(plain_bundle.damage, 0);
        assert!(plain_bundle.extra.is_none());
        let bundle_bar = sunrise_items::properties::stack_bar(
            &items,
            &plain_bundle,
            items.get("minecraft:bundle"),
        )
        .expect("plain stack must inherit prototype bundle_contents for item bar");
        assert_eq!(bundle_bar.width, 4);
    }

    #[test]
    fn decode_stack_record_fast_path_matches_slow_path() {
        let key = mod_api::__private::parts_installation::item_key(1);
        let mut plain_dmg = mod_api::ItemStack::new(key, 3).unwrap();
        plain_dmg.set_damage(5);
        let fast = sunrise_gameplay_common::game::api_values::decode_stack_record(
            &plain_dmg,
            Arc::from("minecraft:diamond_pickaxe"),
        );
        assert_eq!(fast.count, 3);
        assert_eq!(fast.damage, 5);
        assert!(fast.extra.is_none());

        let mut explicit_zero = mod_api::ItemStack::new(key, 1).unwrap();
        explicit_zero.set_damage(0);
        assert_eq!(explicit_zero.damage_component(), Some(0));
        let zero = sunrise_gameplay_common::game::api_values::decode_stack_record(
            &explicit_zero,
            Arc::from("minecraft:diamond_pickaxe"),
        );
        assert_eq!(zero.damage, 0);
        assert!(
            zero.extra
                .as_deref()
                .is_some_and(|e| e.explicit_zero_damage),
            "explicit zero damage must still decode through slow path"
        );
    }

    #[test]
    #[ignore = "daily"]
    fn bench_gui_item_draw_7223() {
        if run_fresh_cases(
            "game::client_side::inventory_slots_client::plain_stack_decorations_tests::bench_gui_item_draw_7223",
            "SUNRISE_TEST_BENCH_GUI_ITEM_7223_CHILD",
            &["bench"],
        ) {
            return;
        }
        use mod_api::DrawContext as _;
        use sunrise_core::nbt::{Compound, JavaString, Tag};

        let frames: usize = std::env::var("SUNRISE_BENCH_FRAMES")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(10);

        fn rss_kib() -> (u64, u64) {
            let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
            let mut rss = 0;
            let mut hwm = 0;
            for line in status.lines() {
                if let Some(rest) = line.strip_prefix("VmRSS:") {
                    rss = rest
                        .split_whitespace()
                        .next()
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0);
                } else if let Some(rest) = line.strip_prefix("VmHWM:") {
                    hwm = rest
                        .split_whitespace()
                        .next()
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0);
                }
            }
            (rss, hwm)
        }

        fn make_api_stack(id: &str, patch: Option<Compound>) -> mod_api::ItemStack {
            let key = mod_api::__private::item_key(id).expect(id);
            let mut s = mod_api::ItemStack::new(key, 1).unwrap();
            if let Some(p) = patch {
                s.set_components(p).unwrap();
            }
            s
        }

        with_game_role_client(fixture_root(), ExecutionRole::Client, |g| {
            g.with_here(|g, lp| {
            let (rss0, _hwm0) = rss_kib();
            let plain_ids: Vec<Arc<str>> = g
                .common
                .res
                .items()
                .registry_order
                .iter()
                .filter(|id| id.as_ref() != "minecraft:air")
                .take(80)
                .cloned()
                .collect();
            let plain_page: Vec<mod_api::ItemStack> = plain_ids
                .iter()
                .map(|id| make_api_stack(id.as_ref(), None))
                .collect();

            let mut comp_page: Vec<mod_api::ItemStack> = Vec::with_capacity(80);
            let potion_ids = [
                "minecraft:healing",
                "minecraft:swiftness",
                "minecraft:strength",
                "minecraft:regeneration",
                "minecraft:fire_resistance",
                "minecraft:water_breathing",
            ];
            for i in 0..30 {
                let mut pc = Compound::new();
                pc.insert(
                    JavaString::from("potion"),
                    Tag::String(potion_ids[i % potion_ids.len()].into()),
                );
                pc.insert(
                    JavaString::from("custom_color"),
                    Tag::Int(0x10_20_30 + (i as i32) * 0x05_07_03),
                );
                let mut patch = Compound::new();
                patch.insert(
                    JavaString::from("minecraft:potion_contents"),
                    Tag::Compound(pc),
                );
                comp_page.push(make_api_stack("minecraft:potion", Some(patch)));
            }
            for i in 0..20 {
                let mut pc = Compound::new();
                pc.insert(
                    JavaString::from("potion"),
                    Tag::String(potion_ids[i % potion_ids.len()].into()),
                );
                pc.insert(
                    JavaString::from("custom_color"),
                    Tag::Int(0x20_40_60 + (i as i32) * 0x03_09_05),
                );
                let mut patch = Compound::new();
                patch.insert(
                    JavaString::from("minecraft:potion_contents"),
                    Tag::Compound(pc),
                );
                comp_page.push(make_api_stack("minecraft:splash_potion", Some(patch)));
            }
            for i in 0..15 {
                let mut pc = Compound::new();
                pc.insert(
                    JavaString::from("potion"),
                    Tag::String(potion_ids[i % potion_ids.len()].into()),
                );
                pc.insert(
                    JavaString::from("custom_color"),
                    Tag::Int(0x30_10_50 + (i as i32) * 0x07_05_03),
                );
                let mut patch = Compound::new();
                patch.insert(
                    JavaString::from("minecraft:potion_contents"),
                    Tag::Compound(pc),
                );
                comp_page.push(make_api_stack("minecraft:tipped_arrow", Some(patch)));
            }
            let armor = [
                "minecraft:leather_helmet",
                "minecraft:leather_chestplate",
                "minecraft:leather_leggings",
                "minecraft:leather_boots",
            ];
            for i in 0..10 {
                let mut patch = Compound::new();
                patch.insert(
                    JavaString::from("minecraft:dyed_color"),
                    Tag::Int(0x40_20_10 + (i as i32) * 0x09_05_07),
                );
                comp_page.push(make_api_stack(armor[i % armor.len()], Some(patch)));
            }
            for i in 0..5 {
                let mut patch = Compound::new();
                patch.insert(JavaString::from("minecraft:damage"), Tag::Int((i + 1) * 50));
                comp_page.push(make_api_stack("minecraft:diamond_pickaxe", Some(patch)));
            }

            // Third page (S1): 40 enchanted/foil items + 20 compasses + 20 clocks.
            let mut foil_dyn_page: Vec<mod_api::ItemStack> = Vec::with_capacity(80);
            for id in plain_ids.iter().take(40) {
                let mut patch = Compound::new();
                patch.insert(
                    JavaString::from("minecraft:enchantment_glint_override"),
                    Tag::Byte(1),
                );
                foil_dyn_page.push(make_api_stack(id.as_ref(), Some(patch)));
            }
            for _ in 0..20 {
                foil_dyn_page.push(make_api_stack("minecraft:compass", None));
            }
            for _ in 0..20 {
                foil_dyn_page.push(make_api_stack("minecraft:clock", None));
            }

            let run_page = |label: &str, page: &[mod_api::ItemStack], check_exact: bool| {
                let mut batch = HudBatch::scratch([640, 360]);
                batch.scale = 2.0;
                let expected_bytes = if check_exact {
                    let mut expected = HudBatch::scratch([640, 360]);
                    expected.scale = 2.0;
                    for (i, api_stack) in page.iter().enumerate() {
                        let x = 200.0 + (i % 10) as f32 * 18.0;
                        let y = 20.0 + (i / 10) as f32 * 18.0;
                        let eng = sunrise_gameplay_common::game::api_values::stack_value(api_stack)
                            .unwrap();
                        let owner = g.player_owner(lp, Some(&eng));
                        let st = g.resolve_item(
                            lp,
                            &eng,
                            sunrise_assets::item_model::DisplayContext::Gui,
                            Some(&owner),
                            0,
                        );
                        let host = g.item_host();
                        sunrise_client::item_render::gui::draw_with_frame(
                            &st,
                            &g.client.client_pack.item_renderer,
                            &g.client.gui.atlas.sprites,
                            &host,
                            &mut expected,
                            x,
                            y,
                            g.client.glint_frame,
                        );
                        g.draw_item_decorations(lp, &mut expected, &eng, x, y, Some(""));
                    }
                    g.client.client_pack.item_renderer.end_gui_frame();
                    Some(bytemuck::cast_slice::<_, u8>(&expected.vertices).to_vec())
                } else {
                    None
                };

                for _ in 0..5 {
                    batch.vertices.clear();
                    let mut ctx = crate::game::host::draw::GameDrawContext {
                        game: g,
                        surface: &mut batch,
                        clip: None,
                        tooltip_font: None,
                        lp: &*lp,
                    };
                    for (i, api_stack) in page.iter().enumerate() {
                        let x = 200.0 + (i % 10) as f32 * 18.0;
                        let y = 20.0 + (i / 10) as f32 * 18.0;
                        assert!(ctx.item_stack(api_stack, [x, y], 16.0));
                    }
                    g.client.client_pack.item_renderer.end_gui_frame();
                }
                if let Some(expected_bytes) = expected_bytes {
                    assert_eq!(
                        bytemuck::cast_slice::<_, u8>(&batch.vertices),
                        expected_bytes.as_slice(),
                        "{label}: cached DrawContext::item_stack output must be bit-exact"
                    );
                }

                let mut frame_ns = Vec::with_capacity(frames);
                let mut ns_cross = 0u128;
                let mut ns_model = 0u128;
                let mut ns_decor = 0u128;
                let mut bucket_frames = 0usize;
                let bucket_stride = (frames / 100).max(1);
                for f in 0..frames {
                    batch.vertices.clear();
                    let t0 = std::time::Instant::now();
                    {
                        let mut ctx = crate::game::host::draw::GameDrawContext {
                            game: g,
                            surface: &mut batch,
                            clip: None,
                            tooltip_font: None,
                            lp: &*lp,
                        };
                        for (i, api_stack) in page.iter().enumerate() {
                            let x = 200.0 + (i % 10) as f32 * 18.0;
                            let y = 20.0 + (i / 10) as f32 * 18.0;
                            std::hint::black_box(ctx.item_stack(api_stack, [x, y], 16.0));
                        }
                    }
                    frame_ns.push(t0.elapsed().as_nanos());
                    g.client.client_pack.item_renderer.end_gui_frame();

                    if f % bucket_stride == 0 {
                        bucket_frames += 1;
                        batch.vertices.clear();
                        for (i, api_stack) in page.iter().enumerate() {
                            let x = 200.0 + (i % 10) as f32 * 18.0;
                            let y = 20.0 + (i / 10) as f32 * 18.0;
                            let t0 = std::time::Instant::now();
                            let (item, _) = g.lookup_gui_item_id(api_stack.item()).unwrap();
                            let eng = g
                                .gui_encode_stack(api_stack, item, batch.scale.max(1.0))
                                .unwrap();
                            let t1 = std::time::Instant::now();
                            g.draw_item_model(lp, &mut batch, &eng, x, y, 0);
                            let t2 = std::time::Instant::now();
                            g.draw_item_decorations(lp, &mut batch, &eng, x, y, Some(""));
                            let t3 = std::time::Instant::now();
                            ns_cross += (t1 - t0).as_nanos();
                            ns_model += (t2 - t1).as_nanos();
                            ns_decor += (t3 - t2).as_nanos();
                        }
                        g.client.client_pack.item_renderer.end_gui_frame();
                    }
                }
                let n = frame_ns.len() as f64;
                let mean_frame_us = frame_ns.iter().sum::<u128>() as f64 / (n * 1000.0);
                let var = frame_ns
                    .iter()
                    .map(|&v| {
                        let d = (v as f64 / 1000.0) - mean_frame_us;
                        d * d
                    })
                    .sum::<f64>()
                    / n;
                let stddev_us = var.sqrt();
                frame_ns.sort_unstable();
                let p50_us = frame_ns[frame_ns.len() / 2] as f64 / 1000.0;
                let p99_us = frame_ns[(frame_ns.len() * 99) / 100] as f64 / 1000.0;
                let per_call_us = mean_frame_us / page.len() as f64;

                let calls = (bucket_frames * page.len()) as f64;
                let cross_us = ns_cross as f64 / (calls * 1000.0);
                let model_us = ns_model as f64 / (calls * 1000.0);
                let decor_us = ns_decor as f64 / (calls * 1000.0);
                let sum_us = cross_us + model_us + decor_us;
                eprintln!(
                    "BENCH_7223[{label}] ({frames}f): mean={mean_frame_us:.2}us p50={p50_us:.2}us p99={p99_us:.2}us sd={stddev_us:.2}us per_call={per_call_us:.3}us | buckets(us/call): cross={cross_us:.3} model={model_us:.3} decor={decor_us:.3} sum={sum_us:.3}",
                );
            };

            run_page("PLAIN_80", &plain_page, true);
            run_page("COMP_80", &comp_page, true);
            run_page("FOIL_DYN_80", &foil_dyn_page, false);

            let all_items: Vec<Arc<str>> = g
                .common
                .res
                .items()
                .registry_order
                .iter()
                .filter(|id| id.as_ref() != "minecraft:air")
                .cloned()
                .collect();
            let mut batch = HudBatch::scratch([640, 360]);
            batch.scale = 2.0;
            for page in all_items.chunks(80) {
                batch.vertices.clear();
                let mut ctx = crate::game::host::draw::GameDrawContext {
                    game: g,
                    surface: &mut batch,
                    clip: None,
                    tooltip_font: None,
                    lp: &*lp,
                };
                for (i, id) in page.iter().enumerate() {
                    let s = make_api_stack(id.as_ref(), None);
                    ctx.item_stack(
                        &s,
                        [
                            200.0 + (i % 10) as f32 * 18.0,
                            20.0 + (i / 10) as f32 * 18.0,
                        ],
                        16.0,
                    );
                }
                g.client.client_pack.item_renderer.end_gui_frame();
            }
            let (rss1, hwm1) = rss_kib();
            eprintln!(
                "MEM_WORST_7223: before_rss={:.2}MiB after_rss={:.2}MiB (delta={:+.2}MiB) peak_hwm={:.2}MiB",
                rss0 as f64 / 1024.0,
                rss1 as f64 / 1024.0,
                (rss1 as i64 - rss0 as i64) as f64 / 1024.0,
                hwm1 as f64 / 1024.0,
            );
        })
        });
    }
}
