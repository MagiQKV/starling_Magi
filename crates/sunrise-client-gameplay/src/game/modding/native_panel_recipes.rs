//! A mod's recipes shown in its item panel's place (`native_panel_recipes`),
//! laid out by the game with its own slots, arrows and
//! buttons, paged to the panel's height, under a title and a back button.
//! The mod hears clicks on their slots, their action buttons, the back
//! button and page turns.
use super::native_panel::{BrowserTooltip, Layout, Owner, browser_stack, inside, wheel_turn};
use mod_api::Stack as BrowserStack;
use std::ops::Deref;
use std::time::Instant;
use sunrise_client::font::Font;
use sunrise_client::hud::{HudBatch, rgba};
use sunrise_gameplay_common::game::native_hooks::{
    NativeRecipeLayout as BrowserLayout, NativeRecipeResult as BrowserResult,
    NativeRecipeView as BrowserRecipe, NativeRecipeWell as BrowserWell,
    NativeWellIcon as BrowserWellIcon, PanelEvent as BrowserEvent,
};
use sunrise_items::items::ItemStack;
use sunrise_sim::item_names::Names;

const SLOT: f32 = 18.0;
/// The title row's height, and the gap under each recipe.
const TITLE: f32 = 18.0;
/// A tab's step: an 18 px slot and a gap.
const TAB: f32 = 20.0;
const GAP: f32 = 6.0;
/// Horizontal pitch and text-row height of a fluid or extra well.
const FLUID_WELL: f32 = 44.0;
const FLUID_TEXT: f32 = 10.0;
const WELL_ROW: f32 = SLOT + FLUID_TEXT;
/// Maximum drawn width of a well's amount label so adjacent wells never touch.
const WELL_LABEL_MAX_WIDTH: f32 = FLUID_WELL - 2.0;
/// The room a line of chances takes under the results, and the step between
/// results when one has a chance and the panel has room: the widest chance
/// text ("99.5%") is 26 px.
const CHANCE_TEXT: f32 = 9.0;
const CHANCE_STEP: f32 = 26.0;

/// Recipes a page may show, slots in one, stacks a slot cycles, and tabs.
const RECIPES: usize = mod_api::RecipePage::MAX_RECIPES;
const RECIPE_SLOTS: usize = mod_api::RecipeView::MAX_SLOTS;
const RESULTS: usize = mod_api::RecipeView::MAX_RESULTS;
const FLUIDS: usize = mod_api::RecipeView::MAX_FLUIDS;
const WELLS: usize = mod_api::RecipeView::MAX_WELLS;
const SLOT_STACKS: usize = mod_api::RecipeView::MAX_STACKS;
const TABS: usize = mod_api::RecipePage::MAX_TABS;

/// What the panel shows instead of its items: a title, tabs (`tab` the
/// selected one) and the recipes.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::game) struct RecipePage {
    pub(in crate::game) title: String,
    pub(in crate::game) tabs: Vec<BrowserStack>,
    pub(in crate::game) tab: u32,
    pub(in crate::game) recipes: Vec<BrowserRecipe>,
}
impl RecipePage {
    /// `native_panel_recipes`' page, cut as `set-recipes` cuts one; none
    /// without recipes (the items again).
    pub(in crate::game) fn new(
        title: &str,
        tabs: Vec<BrowserStack>,
        tab: u32,
        recipes: Vec<BrowserRecipe>,
    ) -> Option<Self> {
        let cycle = |mut list: Vec<BrowserStack>| {
            list.truncate(SLOT_STACKS);
            list
        };
        let recipes: Vec<BrowserRecipe> = recipes
            .into_iter()
            .take(RECIPES)
            .map(|r| BrowserRecipe {
                width: r.width.clamp(1, 3),
                height: r.height.clamp(1, 3),
                slots: r.slots.into_iter().take(RECIPE_SLOTS).map(cycle).collect(),
                results: r
                    .results
                    .into_iter()
                    .take(RESULTS)
                    .map(|BrowserResult { stacks, chance }| BrowserResult {
                        stacks: cycle(stacks),
                        chance: chance
                            .filter(|c| c.is_finite())
                            .map(|c| c.clamp(0.0, 100.0)),
                    })
                    .collect(),
                fluid_inputs: r.fluid_inputs.into_iter().take(FLUIDS).collect(),
                fluid_outputs: r.fluid_outputs.into_iter().take(FLUIDS).collect(),
                extra_inputs: r.extra_inputs.into_iter().take(WELLS).collect(),
                extra_outputs: r.extra_outputs.into_iter().take(WELLS).collect(),
                ..r
            })
            .collect();
        (!recipes.is_empty()).then(|| Self {
            title: title.to_owned(),
            tabs: tabs.into_iter().take(TABS).collect(),
            tab,
            recipes,
        })
    }
}

/// One recipe as the game draws it.
pub(in crate::game) struct Shown {
    layout: BrowserLayout,
    width: usize,
    height: usize,
    /// Each slot's cycling stacks (results last) and preformatted widget label.
    slots: Vec<Vec<(BrowserStack, ItemStack, String)>>,
    /// Each result's chance as it is written under it ("25%"), in order; its
    /// length is the number of result slots at the end of `slots`.
    chances: Vec<Option<String>>,
    fluid_inputs: Vec<Well>,
    fluid_outputs: Vec<Well>,
    extra_inputs: Vec<ExtraWell>,
    extra_outputs: Vec<ExtraWell>,
    note: String,
    action: Option<bool>,
    action_label: String,
}

/// Cache key for panel geometry that affects recipe pagination and clipping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LayoutKey {
    grid_x: u32,
    grid_y: u32,
    width: u32,
    search_y: u32,
}

impl LayoutKey {
    fn from_layout(layout: &Layout) -> Self {
        Self {
            grid_x: layout.grid.0.to_bits(),
            grid_y: layout.grid.1.to_bits(),
            width: layout.width().to_bits(),
            search_y: layout.search[1].to_bits(),
        }
    }
}

/// One recipe page or vertical slice of a tall single recipe.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PageSlice {
    start: usize,
    end: usize,
    scroll_y: f32,
}

/// Cached recipe pagination, heights, and viewport for one layout size.
struct CachedPages {
    key: LayoutKey,
    viewport: [f32; 4],
    slices: Vec<PageSlice>,
    heights: Vec<f32>,
}

impl CachedPages {
    fn build(pages: &Pages, layout: &Layout) -> Self {
        let viewport = recipe_viewport(pages, layout);
        let width = layout.width();
        let room = viewport[3];
        let heights: Vec<f32> = pages.recipes.iter().map(|r| r.height(width)).collect();
        let mut slices = Vec::new();
        let mut page_start = 0usize;
        let mut used = 0.0f32;
        for (i, &h) in heights.iter().enumerate() {
            if h > room && room > 0.0 {
                if page_start < i {
                    slices.push(PageSlice {
                        start: page_start,
                        end: i,
                        scroll_y: 0.0,
                    });
                }
                let max_scroll = (h - room).max(0.0);
                // Overlap consecutive slices by one well row so every well fits whole on at least one slice.
                let step = if room > WELL_ROW {
                    room - WELL_ROW
                } else if room > SLOT {
                    (room - SLOT).max(SLOT * 0.5)
                } else {
                    (room * 0.5).max(1.0)
                };
                let mut scroll_y = 0.0f32;
                loop {
                    slices.push(PageSlice {
                        start: i,
                        end: i + 1,
                        scroll_y,
                    });
                    if scroll_y >= max_scroll {
                        break;
                    }
                    let next = scroll_y + step;
                    scroll_y = if next >= max_scroll { max_scroll } else { next };
                }
                page_start = i + 1;
                used = 0.0;
                continue;
            }
            if used > 0.0 && used + h > room {
                slices.push(PageSlice {
                    start: page_start,
                    end: i,
                    scroll_y: 0.0,
                });
                page_start = i;
                used = 0.0;
            }
            used += h;
        }
        if page_start < heights.len() {
            slices.push(PageSlice {
                start: page_start,
                end: heights.len(),
                scroll_y: 0.0,
            });
        }
        if slices.is_empty() {
            slices.push(PageSlice {
                start: 0,
                end: 0,
                scroll_y: 0.0,
            });
        }
        Self {
            key: LayoutKey::from_layout(layout),
            viewport,
            slices,
            heights,
        }
    }
}

enum ResolvedPages<'a> {
    Cached(&'a CachedPages),
    Built(CachedPages),
}

impl Deref for ResolvedPages<'_> {
    type Target = CachedPages;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Cached(c) => c,
            Self::Built(c) => c,
        }
    }
}

/// Hit-test target under the pointer on the recipe panel.
enum RecipeHover<'a> {
    None,
    Tab(usize),
    Slot {
        recipe: usize,
        slot: usize,
    },
    ExtraWell {
        recipe: usize,
        slot: usize,
        well: &'a ExtraWell,
    },
    Fluid(&'a mod_api::FluidStack),
}

/// The recipes a panel shows, and its page.
pub(in crate::game) struct Pages {
    title: String,
    fitted_title: Option<(u32, String)>,
    /// The tabs' icons, resolved stacks with cached labels, and the selected one.
    tabs: Vec<(BrowserStack, Option<(ItemStack, String)>)>,
    tab: usize,
    recipes: Vec<Shown>,
    page: usize,
    since: Instant,
    font_epoch: u64,
    has_extra_wells: bool,
    has_fluid_wells: bool,
    cache: Option<CachedPages>,
}

impl Pages {
    pub(in crate::game::client_side) fn new(
        items: &sunrise_items::items::Items,
        names: &Names,
        font: &Font,
        shown: &RecipePage,
        old: Option<Pages>,
    ) -> Self {
        let measure = |s: &str| font.width(s);
        let (title, list, tab) = (&shown.title, &shown.recipes, shown.tab as usize);
        let kept = old.filter(|o| o.title == *title && o.tab == tab);
        let cycle = |recipe: usize, slot: usize, stacks: &[BrowserStack]| {
            stacks
                .iter()
                .filter_map(|s| {
                    let resolved = browser_stack(items, s)?;
                    let name = names.display_item(&resolved.item);
                    Some((s.clone(), resolved, format!("{name} {recipe}:{slot}")))
                })
                .collect()
        };
        let mut has_extra_wells = false;
        let mut has_fluid_wells = false;
        let recipes = list
            .iter()
            .enumerate()
            .map(|(recipe, r)| {
                let mut slots: Vec<_> = r
                    .slots
                    .iter()
                    .enumerate()
                    .map(|(k, s)| cycle(recipe, k, s))
                    .collect();
                let base_results = slots.len();
                slots.extend(
                    r.results
                        .iter()
                        .enumerate()
                        .map(|(j, res)| cycle(recipe, base_results + j, &res.stacks)),
                );
                let extra_in_base = slots.len();
                let extra_out_base = extra_in_base + r.extra_inputs.len();
                has_fluid_wells |= !r.fluid_inputs.is_empty() || !r.fluid_outputs.is_empty();
                has_extra_wells |= !r.extra_inputs.is_empty() || !r.extra_outputs.is_empty();
                Shown {
                    layout: r.layout,
                    width: r.width as usize,
                    height: r.height as usize,
                    slots,
                    chances: r
                        .results
                        .iter()
                        .map(|res| res.chance.map(chance_text))
                        .collect(),
                    fluid_inputs: r
                        .fluid_inputs
                        .iter()
                        .map(|f| Well::new_with_measure(f, &measure))
                        .collect(),
                    fluid_outputs: r
                        .fluid_outputs
                        .iter()
                        .map(|f| Well::new_with_measure(f, &measure))
                        .collect(),
                    extra_inputs: r
                        .extra_inputs
                        .iter()
                        .enumerate()
                        .map(|(j, well)| {
                            ExtraWell::new_with_measure(
                                items,
                                Some(names),
                                well,
                                recipe,
                                extra_in_base + j,
                                &measure,
                            )
                        })
                        .collect(),
                    extra_outputs: r
                        .extra_outputs
                        .iter()
                        .enumerate()
                        .map(|(j, well)| {
                            ExtraWell::new_with_measure(
                                items,
                                Some(names),
                                well,
                                recipe,
                                extra_out_base + j,
                                &measure,
                            )
                        })
                        .collect(),
                    note: r.note.clone(),
                    action: r.action,
                    action_label: if r.action.is_some() {
                        format!("+ {recipe}")
                    } else {
                        String::new()
                    },
                }
            })
            .collect();
        Self {
            title: title.clone(),
            fitted_title: None,
            tabs: shown
                .tabs
                .iter()
                .map(|t| {
                    let resolved = browser_stack(items, t).map(|stack| {
                        let name = names.display_item(&stack.item);
                        (stack, format!("{name} tab"))
                    });
                    (t.clone(), resolved)
                })
                .collect(),
            tab,
            recipes,
            page: kept.as_ref().map_or(0, |o| o.page),
            since: kept.map_or_else(Instant::now, |o| o.since),
            font_epoch: font.epoch(),
            has_extra_wells,
            has_fluid_wells,
            cache: None,
        }
    }

    fn ensure_font(&mut self, font: &Font) {
        let epoch = font.epoch();
        if self.font_epoch == epoch {
            return;
        }
        let measure = |s: &str| font.width(s);
        for r in &mut self.recipes {
            for well in r.fluid_inputs.iter_mut().chain(&mut r.fluid_outputs) {
                well.refit_amount(&measure);
            }
            for well in r.extra_inputs.iter_mut().chain(&mut r.extra_outputs) {
                well.refit_amount(&measure);
            }
        }
        self.fitted_title = None;
        self.font_epoch = epoch;
    }

    fn ensure_cached(&mut self, layout: &Layout) -> &CachedPages {
        let key = LayoutKey::from_layout(layout);
        let valid = self.cache.as_ref().is_some_and(|c| c.key == key);
        if !valid {
            self.cache = Some(CachedPages::build(self, layout));
        }
        self.cache.as_ref().expect("cache populated")
    }

    fn resolve_pages(&self, layout: &Layout) -> ResolvedPages<'_> {
        let key = LayoutKey::from_layout(layout);
        if let Some(cached) = self.cache.as_ref().filter(|c| c.key == key) {
            ResolvedPages::Cached(cached)
        } else {
            ResolvedPages::Built(CachedPages::build(self, layout))
        }
    }

    fn ensure_fitted_title(&mut self, font: &Font, room: f32) {
        let bits = room.to_bits();
        if self
            .fitted_title
            .as_ref()
            .is_some_and(|(cached, _)| *cached == bits)
        {
            return;
        }
        // Cut to the panel with vanilla's ellipsis (CommonComponents.ELLIPSIS).
        let shown = if font.fit(&self.title, room) >= self.title.chars().count() {
            self.title.clone()
        } else {
            let fit = font.fit(&self.title, room - font.width("..."));
            let kept: String = self.title.chars().take(fit).collect();
            format!("{}...", sunrise_core::java_string::strip_trailing(&kept))
        };
        self.fitted_title = Some((bits, shown));
    }

    fn hover_at(&self, layout: &Layout, cursor: (f32, f32)) -> RecipeHover<'_> {
        if !inside(cursor, layout.area) {
            return RecipeHover::None;
        }
        if !self.tabs.is_empty() {
            let tab_top = layout.grid.1 + TITLE + 3.0;
            if cursor.1 >= tab_top
                && let Some(idx) = tab_hit(self.tabs.len(), layout, cursor)
            {
                return RecipeHover::Tab(idx);
            }
        }
        let cached = self.resolve_pages(layout);
        let vp = cached.viewport;
        if !inside(cursor, vp) {
            return RecipeHover::None;
        }
        let page = self.page.min(cached.slices.len() - 1);
        let slice = cached.slices[page];
        let room = layout.width();
        let x = layout.grid.0;
        let mut y = vp[1] - slice.scroll_y;
        for i in slice.start..slice.end {
            let h = cached.heights[i];
            if cursor.1 >= y && cursor.1 < y + h {
                let r = &self.recipes[i];
                let slots = r.slot_layout(room);
                if cursor.1 < y + slots.block {
                    for k in 0..r.slots.len() {
                        if let Some((sx, sy)) = slots.slot_pos(k)
                            && inside(cursor, [x + sx, y + sy, SLOT, SLOT])
                        {
                            return RecipeHover::Slot { recipe: i, slot: k };
                        }
                    }
                    return RecipeHover::None;
                }
                if !self.has_extra_wells && !self.has_fluid_wells {
                    return RecipeHover::None;
                }
                let has_extra = self.has_extra_wells
                    && (!r.extra_inputs.is_empty() || !r.extra_outputs.is_empty());
                let has_fluid = self.has_fluid_wells
                    && (!r.fluid_inputs.is_empty() || !r.fluid_outputs.is_empty());
                if !has_extra && !has_fluid {
                    return RecipeHover::None;
                }
                let wells = r.well_layout(room, slots.block);
                if has_extra {
                    for (j, well) in r.extra_inputs.iter().enumerate() {
                        let (sx, sy) = wells.extra_input(j);
                        if inside(cursor, [x + sx, y + sy, SLOT, SLOT]) {
                            return RecipeHover::ExtraWell {
                                recipe: i,
                                slot: r.extra_input_slot(j),
                                well,
                            };
                        }
                    }
                    for (j, well) in r.extra_outputs.iter().enumerate() {
                        let (sx, sy) = wells.extra_output(j);
                        if inside(cursor, [x + sx, y + sy, SLOT, SLOT]) {
                            return RecipeHover::ExtraWell {
                                recipe: i,
                                slot: r.extra_output_slot(j),
                                well,
                            };
                        }
                    }
                }
                if has_fluid {
                    for (j, well) in r.fluid_inputs.iter().enumerate() {
                        let (sx, sy) = wells.fluid_input(j);
                        if inside(cursor, [x + sx, y + sy, SLOT, SLOT]) {
                            return RecipeHover::Fluid(&well.stack);
                        }
                    }
                    for (j, well) in r.fluid_outputs.iter().enumerate() {
                        let (sx, sy) = wells.fluid_output(j);
                        if inside(cursor, [x + sx, y + sy, SLOT, SLOT]) {
                            return RecipeHover::Fluid(&well.stack);
                        }
                    }
                }
                return RecipeHover::None;
            }
            y += h;
        }
        RecipeHover::None
    }
}

/// Zero-allocation slot, arrow, and action geometry for one recipe at a given width.
#[derive(Clone, Copy, Debug)]
struct SlotLayout {
    grid_w: Option<usize>,
    input_count: usize,
    shown_inputs: usize,
    first_result: (f32, f32),
    result_step: f32,
    chance_lines: f32,
    arrow: (f32, f32),
    action: (f32, f32),
    block: f32,
}

impl SlotLayout {
    fn slot_pos(&self, index: usize) -> Option<(f32, f32)> {
        if index < self.input_count {
            if index >= self.shown_inputs {
                return None;
            }
            return Some(match self.grid_w {
                Some(w) => ((index % w) as f32 * SLOT, (index / w) as f32 * SLOT),
                None => (index as f32 * SLOT, 0.0),
            });
        }
        let j = index - self.input_count;
        Some((
            self.first_result.0 + j as f32 * self.result_step,
            self.first_result.1,
        ))
    }
}

/// Zero-allocation index-based geometry for a recipe's fluid and extra wells.
#[derive(Clone, Copy, Debug)]
struct WellLayout {
    per_row: usize,
    inputs_top: f32,
    outputs_top: f32,
    fluid_inputs: usize,
    fluid_outputs: usize,
    used: f32,
}

impl WellLayout {
    fn pos(&self, top: f32, index: usize) -> (f32, f32) {
        (
            (index % self.per_row) as f32 * FLUID_WELL,
            top + (index / self.per_row) as f32 * WELL_ROW,
        )
    }
    fn fluid_input(&self, index: usize) -> (f32, f32) {
        self.pos(self.inputs_top, index)
    }
    fn extra_input(&self, index: usize) -> (f32, f32) {
        self.pos(self.inputs_top, self.fluid_inputs + index)
    }
    fn fluid_output(&self, index: usize) -> (f32, f32) {
        self.pos(self.outputs_top, index)
    }
    fn extra_output(&self, index: usize) -> (f32, f32) {
        self.pos(self.outputs_top, self.fluid_outputs + index)
    }
}

impl Shown {
    /// Input-block size, grid width (for `Grid` layout), and maximum visible input slots.
    fn inputs_metrics(&self) -> ((f32, f32), Option<usize>, usize) {
        let inputs = self.slots.len() - self.chances.len();
        match self.layout {
            BrowserLayout::Grid => {
                // Slots past the grid continue in rows under it.
                let w = self.width.max(1);
                let h = self.height.max(1).max(inputs.div_ceil(w));
                ((w as f32 * SLOT, h as f32 * SLOT), Some(w), w * h)
            }
            // The input over the flame.
            BrowserLayout::Cooking => ((SLOT, 2.0 * SLOT), None, 1),
            BrowserLayout::Single => ((SLOT, SLOT), None, 1),
            BrowserLayout::Smithing => ((3.0 * SLOT, SLOT), None, 3),
            BrowserLayout::Brewing => ((2.0 * SLOT, SLOT), None, 2),
        }
    }

    fn result_step_for(&self, inputs_w: f32, room: f32) -> (f32, f32) {
        let n = self.chances.len();
        if !self.chances.iter().any(Option::is_some) {
            return (SLOT, 0.0);
        }
        let first = inputs_w + 32.0;
        if first + n.saturating_sub(1) as f32 * CHANCE_STEP + SLOT <= room {
            (CHANCE_STEP, 1.0)
        } else {
            (SLOT, if n > 1 { 2.0 } else { 1.0 })
        }
    }

    /// Computes slot, arrow, action, and block-height geometry without allocating.
    fn slot_layout(&self, room: f32) -> SlotLayout {
        let ((w, h), grid_w, max_inputs) = self.inputs_metrics();
        let input_count = self.slots.len() - self.chances.len();
        let shown_inputs = input_count.min(max_inputs);
        let arrow = (w + 4.0, ((h - 16.0) / 2.0).floor());
        let first_result = (w + 32.0, ((h - SLOT) / 2.0).floor());
        let (result_step, chance_lines) = self.result_step_for(w, room);
        let last_result = (
            first_result.0 + self.chances.len().saturating_sub(1) as f32 * result_step,
            first_result.1,
        );
        let action = if last_result.0 + SLOT + 16.0 <= room {
            (last_result.0 + SLOT + 4.0, ((h - 12.0) / 2.0).floor())
        } else {
            // Under the result, past the lines its chance is written on.
            (
                last_result.0 + 3.0,
                last_result.1 + SLOT + chance_lines * CHANCE_TEXT + 2.0,
            )
        };
        let block = h.max(((h - SLOT) / 2.0).floor() + SLOT + chance_lines * CHANCE_TEXT);
        let block = match self.action {
            Some(_) => block.max(action.1 + 12.0),
            None => block,
        };
        SlotLayout {
            grid_w,
            input_count,
            shown_inputs,
            first_result,
            result_step,
            chance_lines,
            arrow,
            action,
            block,
        }
    }

    /// Computes fluid and extra well row positions and height without allocating.
    fn well_layout(&self, room: f32, block: f32) -> WellLayout {
        let per_row = ((room / FLUID_WELL).floor() as usize).max(1);
        let inputs_n = self.fluid_inputs.len() + self.extra_inputs.len();
        let outputs_n = self.fluid_outputs.len() + self.extra_outputs.len();
        let inputs_top = block + 2.0;
        let input_rows = inputs_n.div_ceil(per_row);
        let outputs_top = inputs_top + input_rows as f32 * WELL_ROW;
        let output_rows = outputs_n.div_ceil(per_row);
        let used = if inputs_n == 0 && outputs_n == 0 {
            0.0
        } else {
            2.0 + (input_rows + output_rows) as f32 * WELL_ROW
        };
        WellLayout {
            per_row,
            inputs_top,
            outputs_top,
            fluid_inputs: self.fluid_inputs.len(),
            fluid_outputs: self.fluid_outputs.len(),
            used,
        }
    }

    fn extra_input_slot(&self, index: usize) -> usize {
        self.slots.len() + index
    }

    fn extra_output_slot(&self, index: usize) -> usize {
        self.slots.len() + self.extra_inputs.len() + index
    }

    fn height(&self, room: f32) -> f32 {
        let note = if self.note.is_empty() { 0.0 } else { 11.0 };
        let block = self.slot_layout(room).block;
        block + self.well_layout(room, block).used + note + GAP
    }
}

/// A fluid well as it is drawn: its look and its texts, made once when the
/// page is set.
#[derive(Clone, Debug)]
struct Well {
    /// The fluid the well shows, for its tooltip.
    stack: mod_api::FluidStack,
    /// The fluid's atlas sprite; none draws a flat square of the tint.
    sprite: Option<String>,
    tint: u32,
    /// Compact amount text fitted to the well width, drawn under the slot.
    amount: String,
    /// The fluid's name and full exact amount, for the widget list.
    label: String,
}

impl Well {
    #[cfg(test)]
    fn new(fluid: &mod_api::FluidStack) -> Self {
        Self::new_with_measure(fluid, &approx_text_width)
    }

    fn new_with_measure(fluid: &mod_api::FluidStack, measure: &impl Fn(&str) -> f32) -> Self {
        let (sprite, tint, name) = fluid_well_look(fluid);
        let full = format!("{} mB", fluid.amount);
        let amount = format_fluid_display_amount(fluid.amount, WELL_LABEL_MAX_WIDTH, measure);
        Self {
            stack: fluid.clone(),
            sprite,
            tint,
            label: format!("{name} {full}"),
            amount,
        }
    }

    fn refit_amount(&mut self, measure: &impl Fn(&str) -> f32) {
        self.amount = format_fluid_display_amount(self.stack.amount, WELL_LABEL_MAX_WIDTH, measure);
    }
}

fn fluid_well_look(fluid: &mod_api::FluidStack) -> (Option<String>, u32, String) {
    let id = mod_api::__private::fluid_identity_name(&fluid.fluid);
    let look = sunrise_sim::mod_content::fluid_look(&id);
    let tint = fluid_tint(&id, look.as_ref().and_then(|l| l.tint));
    let name = if fluid.key().is_some() {
        sunrise_client::fluid_tooltip::fluid_name(&id)
    } else {
        sunrise_game_data::lang::get("sunrise.fluid.unknown")
    };
    (look.and_then(|l| l.sprite), tint, name)
}

/// Vanilla-metric fallback width used in unit tests without a loaded font atlas.
#[cfg(test)]
fn approx_text_width(s: &str) -> f32 {
    s.chars()
        .map(|c| match c {
            ' ' => 4.0,
            '.' | ':' | '!' | 'i' => 2.0,
            'l' | '\'' => 3.0,
            _ => 6.0,
        })
        .sum()
}

/// Abbreviates an integer magnitude with SI suffixes (`k`, `M`, `G`, `T`, `P`, `E`).
fn compact_number(amount: i64) -> String {
    let sign = if amount < 0 { "-" } else { "" };
    let abs = amount.unsigned_abs();
    if abs < 1_000 {
        return amount.to_string();
    }
    const UNITS: [(u64, char); 6] = [
        (1_000, 'k'),
        (1_000_000, 'M'),
        (1_000_000_000, 'G'),
        (1_000_000_000_000, 'T'),
        (1_000_000_000_000_000, 'P'),
        (1_000_000_000_000_000_000, 'E'),
    ];
    let mut tier = 0;
    while tier + 1 < UNITS.len() && abs >= UNITS[tier + 1].0 {
        tier += 1;
    }
    loop {
        let (div, sym) = UNITS[tier];
        let whole = abs / div;
        if whole < 10 {
            let tenths = ((u128::from(abs) * 10 + u128::from(div / 2)) / u128::from(div)) as u64;
            if tenths >= 100 {
                return format!("{sign}{}{sym}", tenths / 10);
            }
            let frac = tenths % 10;
            if frac == 0 {
                return format!("{sign}{}{sym}", tenths / 10);
            }
            return format!("{sign}{}.{frac}{sym}", tenths / 10);
        }
        let rounded = ((u128::from(abs) + u128::from(div / 2)) / u128::from(div)) as u64;
        if rounded >= 1_000 && tier + 1 < UNITS.len() {
            tier += 1;
            continue;
        }
        return format!("{sign}{rounded}{sym}");
    }
}

/// Truncates `text` with `"..."` so its measured width stays within `max_width`.
fn fit_text_width(text: &str, max_width: f32, measure: &impl Fn(&str) -> f32) -> String {
    if measure(text) <= max_width {
        return text.to_owned();
    }
    let ellipsis = "...";
    let use_ellipsis = measure(ellipsis) <= max_width;
    let mut kept = String::new();
    let mut candidate = String::new();
    for ch in text.chars() {
        candidate.clear();
        candidate.push_str(&kept);
        candidate.push(ch);
        if use_ellipsis {
            candidate.push_str(ellipsis);
        }
        if measure(&candidate) > max_width {
            break;
        }
        kept.push(ch);
    }
    if use_ellipsis {
        format!(
            "{}{ellipsis}",
            sunrise_core::java_string::strip_trailing(&kept)
        )
    } else {
        kept
    }
}

/// Formats an extra well's exact amount and unit, omitting zero amounts.
fn format_well_amount(amount: i64, unit: &str, default_mb: bool) -> String {
    if amount == 0 {
        return String::new();
    }
    if !unit.is_empty() {
        format!("{amount} {unit}")
    } else if default_mb {
        format!("{amount} mB")
    } else {
        amount.to_string()
    }
}

/// Formats an extra well's on-panel label to fit cleanly inside `max_width`.
fn format_well_display_amount(
    amount: i64,
    unit: &str,
    default_mb: bool,
    max_width: f32,
    measure: &impl Fn(&str) -> f32,
) -> String {
    if amount == 0 {
        return String::new();
    }
    let full = format_well_amount(amount, unit, default_mb);
    if measure(&full) <= max_width {
        return full;
    }
    let suffix = if !unit.is_empty() {
        Some(unit)
    } else if default_mb {
        Some("mB")
    } else {
        None
    };
    let compact = compact_number(amount);
    if let Some(u) = suffix {
        let spaced = format!("{compact} {u}");
        if measure(&spaced) <= max_width {
            return spaced;
        }
        let tight = format!("{compact}{u}");
        if measure(&tight) <= max_width {
            return tight;
        }
        fit_text_width(&spaced, max_width, measure)
    } else {
        fit_text_width(&compact, max_width, measure)
    }
}

fn format_fluid_display_amount(
    amount: u32,
    max_width: f32,
    measure: &impl Fn(&str) -> f32,
) -> String {
    if amount == 0 {
        return fit_text_width("0 mB", max_width, measure);
    }
    format_well_display_amount(i64::from(amount), "mB", true, max_width, measure)
}

#[derive(Clone, Debug)]
enum ExtraWellKind {
    Item {
        sent: BrowserStack,
        stack: Option<ItemStack>,
    },
    Fluid {
        stack: mod_api::FluidStack,
        sprite: Option<String>,
        tint: u32,
    },
    Sprite {
        name: String,
        tint: u32,
    },
}

/// Resolved extra well with cached display text, exact hover text, and widget label.
#[derive(Clone, Debug)]
struct ExtraWell {
    kind: ExtraWellKind,
    raw_amount: i64,
    raw_unit: String,
    /// Exact formatted amount for hover tooltips, or `""` when zero.
    full_amount: String,
    /// Compact width-fitted amount drawn under the well, or `""` when zero.
    display_amount: String,
    /// Custom tooltip lines converted once from `mod_api::Text`; empty uses the icon default.
    tooltip: Vec<(sunrise_game_data::text::Text, u32)>,
    /// Preformatted widget label (`"<name> <recipe>:<slot>"`), built once on page load.
    widget_label: String,
}

impl ExtraWell {
    #[cfg(test)]
    fn new(items: &sunrise_items::items::Items, well: &BrowserWell) -> Self {
        Self::new_with_measure(items, None, well, 0, 0, &approx_text_width)
    }

    fn new_with_measure(
        items: &sunrise_items::items::Items,
        names: Option<&Names>,
        well: &BrowserWell,
        recipe: usize,
        slot: usize,
        measure: &impl Fn(&str) -> f32,
    ) -> Self {
        let tooltip: Vec<(sunrise_game_data::text::Text, u32)> = well
            .tooltip
            .iter()
            .map(|line| (sunrise_sim::api_text::to_engine_inprocess(line), u32::MAX))
            .collect();
        let default_mb = matches!(well.icon, BrowserWellIcon::Fluid(_));
        let full_amount = format_well_amount(well.amount, &well.unit, default_mb);
        let display_amount = format_well_display_amount(
            well.amount,
            &well.unit,
            default_mb,
            WELL_LABEL_MAX_WIDTH,
            measure,
        );
        let (kind, default_label) = match &well.icon {
            BrowserWellIcon::Item(sent) => {
                let stack = browser_stack(items, sent);
                let label = match &stack {
                    Some(resolved) => match names {
                        Some(names) => names.display_item(&resolved.item),
                        None if !full_amount.is_empty() => {
                            format!("{} {full_amount}", resolved.item)
                        }
                        None => resolved.item.to_string(),
                    },
                    None => full_amount.clone(),
                };
                (
                    ExtraWellKind::Item {
                        sent: sent.clone(),
                        stack,
                    },
                    label,
                )
            }
            BrowserWellIcon::Fluid(fluid) => {
                let (sprite, tint, name) = fluid_well_look(fluid);
                let label = if full_amount.is_empty() {
                    name
                } else {
                    format!("{name} {full_amount}")
                };
                (
                    ExtraWellKind::Fluid {
                        stack: fluid.clone(),
                        sprite,
                        tint,
                    },
                    label,
                )
            }
            BrowserWellIcon::Sprite { name, tint } => {
                let label = if full_amount.is_empty() {
                    name.clone()
                } else {
                    full_amount.clone()
                };
                (
                    ExtraWellKind::Sprite {
                        name: name.clone(),
                        tint: *tint,
                    },
                    label,
                )
            }
        };
        let base_label = tooltip
            .first()
            .map(|(line, _)| line.plain())
            .unwrap_or(default_label);
        Self {
            kind,
            raw_amount: well.amount,
            raw_unit: well.unit.clone(),
            full_amount,
            display_amount,
            tooltip,
            widget_label: format!("{base_label} {recipe}:{slot}"),
        }
    }

    fn refit_amount(&mut self, measure: &impl Fn(&str) -> f32) {
        let default_mb = matches!(self.kind, ExtraWellKind::Fluid { .. });
        self.display_amount = format_well_display_amount(
            self.raw_amount,
            &self.raw_unit,
            default_mb,
            WELL_LABEL_MAX_WIDTH,
            measure,
        );
    }

    fn is_clickable(&self) -> bool {
        !matches!(self.kind, ExtraWellKind::Item { stack: None, .. })
    }

    fn hover_tooltip(&self) -> Option<BrowserTooltip> {
        if !self.tooltip.is_empty() {
            return Some(BrowserTooltip::Lines(self.tooltip.clone()));
        }
        match &self.kind {
            ExtraWellKind::Item { stack, .. } => stack.clone().map(BrowserTooltip::Stack),
            ExtraWellKind::Fluid { stack, .. } => Some(BrowserTooltip::Fluid(stack.clone())),
            ExtraWellKind::Sprite { .. } => (!self.full_amount.is_empty())
                .then(|| BrowserTooltip::Text(self.full_amount.clone())),
        }
    }

    /// Click payload for `SlotClicked`: `Some(Some)` for resolved items, `Some(None)` for non-item wells, `None` for unresolved items.
    fn click_payload(&self) -> Option<Option<BrowserStack>> {
        match &self.kind {
            ExtraWellKind::Item {
                sent,
                stack: Some(_),
            } => Some(Some(sent.clone())),
            ExtraWellKind::Item { stack: None, .. } => None,
            ExtraWellKind::Fluid { .. } | ExtraWellKind::Sprite { .. } => Some(None),
        }
    }

    fn pointed_item(&self) -> Option<(BrowserStack, ItemStack)> {
        match &self.kind {
            ExtraWellKind::Item {
                sent,
                stack: Some(stack),
            } => Some((sent.clone(), stack.clone())),
            _ => None,
        }
    }
}

/// A fluid's colour: its look's tint, else vanilla water's and lava's, else grey.
pub(in crate::game) fn fluid_tint(fluid: &str, look: Option<u32>) -> u32 {
    look.unwrap_or(match fluid {
        "minecraft:water" => 0xFF3F76E4,
        "minecraft:lava" => 0xFFFF6A00,
        _ => 0xFF9A9A9A,
    })
}

/// A chance as the panel writes it: a whole percent as "25%", else "12.5%".
fn chance_text(chance: f32) -> String {
    if (chance - chance.round()).abs() < 0.05 {
        format!("{}%", chance.round() as u32)
    } else {
        format!("{chance:.1}%") // java-string: mod panel chance text, not vanilla
    }
}

/// Position of tab `index` under the title row, computed in O(1).
fn tab_place(layout: &Layout, index: usize) -> (f32, f32) {
    let per_row = ((layout.width() / TAB).floor() as usize).max(1);
    (
        layout.grid.0 + (index % per_row) as f32 * TAB,
        layout.grid.1 + TITLE + 3.0 + (index / per_row) as f32 * TAB,
    )
}

/// Tab index under `cursor`, if any, computed without allocating.
fn tab_hit(count: usize, layout: &Layout, cursor: (f32, f32)) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let dx = cursor.0 - layout.grid.0;
    let dy = cursor.1 - (layout.grid.1 + TITLE + 3.0);
    if dx < 0.0 || dy < 0.0 {
        return None;
    }
    let per_row = ((layout.width() / TAB).floor() as usize).max(1);
    let col = (dx / TAB).floor() as usize;
    let row = (dy / TAB).floor() as usize;
    if col >= per_row {
        return None;
    }
    let index = row * per_row + col;
    if index >= count {
        return None;
    }
    let (x, y) = tab_place(layout, index);
    inside(cursor, [x, y, SLOT, SLOT]).then_some(index)
}

/// Where the recipes start: under the title row and the tabs.
fn recipes_top(pages: &Pages, layout: &Layout) -> f32 {
    if pages.tabs.is_empty() {
        layout.grid.1 + TITLE
    } else {
        tab_place(layout, pages.tabs.len() - 1).1 + TAB + 3.0
    }
}

/// Shared recipe body viewport `[x, y, w, h]` used by both drawing and hit testing.
fn recipe_viewport(pages: &Pages, layout: &Layout) -> [f32; 4] {
    let top = recipes_top(pages, layout);
    let bottom = (layout.search[1] - 4.0).max(top);
    [layout.grid.0, top, layout.width(), bottom - top]
}

/// Intersects `rect` with `viewport`, returning `None` when completely clipped out.
fn clip_rect(rect: [f32; 4], viewport: [f32; 4]) -> Option<[f32; 4]> {
    let x0 = rect[0].max(viewport[0]);
    let y0 = rect[1].max(viewport[1]);
    let x1 = (rect[0] + rect[2]).min(viewport[0] + viewport[2]);
    let y1 = (rect[1] + rect[3]).min(viewport[1] + viewport[3]);
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0])
}

impl crate::game::ClientGame<'_> {
    fn back_button(&self, layout: &Layout) -> ([f32; 4], String) {
        let label = self.translate_with_fallback("gui.back", "Back");
        let w = HudBatch::text_width(&self.client.gui.atlas, &label) + 8.0;
        ([layout.grid.0, layout.grid.1, w, 14.0], label)
    }

    /// What a slot of a shown recipe holds now: its stacks cycle once a second.
    fn recipe_slot_now(
        &self,
        recipe: usize,
        slot: usize,
    ) -> Option<&(BrowserStack, ItemStack, String)> {
        let pages = self.client.panel.recipes.as_ref()?;
        let stacks = pages.recipes.get(recipe)?.slots.get(slot)?;
        let n = pages.since.elapsed().as_secs() as usize;
        stacks.get(n % stacks.len().max(1))
    }

    /// Tooltip for whatever recipe tab, slot, extra well, or fluid well sits under the pointer.
    pub(in crate::game::client_side) fn recipe_hovered_tooltip(
        &self,
        layout: &Layout,
    ) -> Option<BrowserTooltip> {
        let pages = self.client.panel.recipes.as_ref()?;
        match pages.hover_at(layout, self.client.cursor) {
            RecipeHover::None => None,
            RecipeHover::Tab(i) => pages
                .tabs
                .get(i)?
                .1
                .as_ref()
                .map(|(stack, _)| BrowserTooltip::Stack(stack.clone())),
            RecipeHover::Slot { recipe, slot } => self
                .recipe_slot_now(recipe, slot)
                .map(|(_, stack, _)| BrowserTooltip::Stack(stack.clone())),
            RecipeHover::ExtraWell { well, .. } => well.hover_tooltip(),
            RecipeHover::Fluid(fluid) => Some(BrowserTooltip::Fluid(fluid.clone())),
        }
    }

    /// Item stack under the pointer on the recipe panel (tab, slot, or `WellIcon::Item` extra well).
    pub(in crate::game::client_side) fn recipe_pointed_stack(
        &self,
        layout: &Layout,
    ) -> Option<(BrowserStack, ItemStack)> {
        let pages = self.client.panel.recipes.as_ref()?;
        match pages.hover_at(layout, self.client.cursor) {
            RecipeHover::Tab(i) => {
                let (sent, resolved) = pages.tabs.get(i)?;
                Some((sent.clone(), resolved.as_ref()?.0.clone()))
            }
            RecipeHover::Slot { recipe, slot } => {
                let (sent, stack, _) = self.recipe_slot_now(recipe, slot)?;
                Some((sent.clone(), stack.clone()))
            }
            RecipeHover::ExtraWell { well, .. } => well.pointed_item(),
            RecipeHover::Fluid(_) | RecipeHover::None => None,
        }
    }

    /// Draws the title row, the page's recipes and the page arrows.
    pub(in crate::game::client_side) fn draw_browser_recipes(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        layout: &Layout,
    ) {
        if self.client.panel.recipes.is_none() {
            return;
        }
        let cursor = self.client.cursor;
        let (back, label) = self.back_button(layout);
        let title_room = layout.width() - back[2] - 4.0;
        let (pages_n, page, slice, vp) = {
            let pages = self.client.panel.recipes.as_mut().expect("checked");
            pages.ensure_font(&self.client.gui.atlas.font);
            pages.ensure_fitted_title(&self.client.gui.atlas.font, title_room);
            let page_raw = pages.page;
            let cached = pages.ensure_cached(layout);
            let pages_n = cached.slices.len();
            let page = page_raw.min(pages_n - 1);
            (pages_n, page, cached.slices[page], cached.viewport)
        };
        let atlas = &self.client.gui.atlas;
        let hover = inside(cursor, back);
        let sprite = if hover {
            "widget/button_highlighted"
        } else {
            "widget/button"
        };
        sunrise_client::ui::nine_slice(
            batch,
            atlas,
            sprite,
            back[0],
            back[1],
            back[2],
            back[3],
            u32::MAX,
        );
        batch.text(atlas, &label, back[0] + 4.0, back[1] + 3.0, u32::MAX, true);
        sunrise_client::widgets::record(&label, back, true);
        if let Some(pages) = &self.client.panel.recipes
            && let Some((_, shown_title)) = &pages.fitted_title
        {
            batch.text(
                atlas,
                shown_title,
                back[0] + back[2] + 4.0,
                back[1] + 3.0,
                u32::MAX,
                true,
            );
        }
        self.draw_recipe_tabs(lp, batch, layout);
        if pages_n > 1 {
            let labels = [
                self.translate_with_fallback("gui.recipebook.previous_page", "Previous Page"),
                self.translate_with_fallback("gui.recipebook.next_page", "Next Page"),
            ];
            let visible = [page > 0, page + 1 < pages_n];
            let atlas = &self.client.gui.atlas;
            for (((x, y), name), (label, visible)) in layout
                .arrows()
                .into_iter()
                .zip(["page_backward", "page_forward"])
                .zip(labels.iter().zip(visible))
            {
                if !visible {
                    continue;
                }
                let suffix = if inside(cursor, [x, y, 12.0, 17.0]) {
                    "_highlighted"
                } else {
                    ""
                };
                sunrise_client::ui::nine_slice(
                    batch,
                    atlas,
                    &format!("recipe_book/{name}{suffix}"),
                    x,
                    y,
                    12.0,
                    17.0,
                    u32::MAX,
                );
                sunrise_client::widgets::record(label, [x, y, 12.0, 17.0], true);
            }
            let text = format!("{}/{pages_n}", page + 1);
            let w = HudBatch::text_width(atlas, &text);
            let x = (layout.grid.0 + (layout.width() - w) / 2.0).floor();
            batch.text(atlas, &text, x, layout.arrows_y + 5.0, u32::MAX, true);
        }
        let clip_start = batch.vertices.len();
        if let Some(pages) = &self.client.panel.recipes {
            let cached = pages.resolve_pages(layout);
            let room = layout.width();
            let x = layout.grid.0;
            let mut y = vp[1] - slice.scroll_y;
            let vp_bottom = vp[1] + vp[3];
            let elapsed_secs = pages.since.elapsed().as_secs() as usize;
            for i in slice.start..slice.end {
                let recipe_h = cached.heights[i];
                if y + recipe_h <= vp[1] || y >= vp_bottom {
                    y += recipe_h;
                    continue;
                }
                let r = &pages.recipes[i];
                let slots = r.slot_layout(room);
                let wells = r.well_layout(room, slots.block);
                let atlas = &self.client.gui.atlas;
                for k in 0..r.slots.len() {
                    let Some((sx, sy)) = slots.slot_pos(k) else {
                        continue;
                    };
                    sunrise_client::ui::nine_slice(
                        batch,
                        atlas,
                        "container/slot",
                        x + sx,
                        y + sy,
                        18.0,
                        18.0,
                        u32::MAX,
                    );
                }
                if r.layout == BrowserLayout::Cooking {
                    sunrise_client::ui::nine_slice(
                        batch,
                        atlas,
                        "container/furnace/lit_progress",
                        x + 2.0,
                        y + SLOT + 2.0,
                        14.0,
                        14.0,
                        u32::MAX,
                    );
                }
                sunrise_client::ui::nine_slice(
                    batch,
                    atlas,
                    "container/furnace/burn_progress",
                    x + slots.arrow.0,
                    y + slots.arrow.1,
                    24.0,
                    16.0,
                    u32::MAX,
                );
                if self.client.screen != super::Screen::Creative
                    && let Some(enabled) = r.action
                {
                    let rect = [x + slots.action.0, y + slots.action.1, 12.0, 12.0];
                    let clipped = clip_rect(rect, vp);
                    let sprite = match (enabled, clipped.is_some_and(|c| inside(cursor, c))) {
                        (false, _) => "widget/button_disabled",
                        (true, true) => "widget/button_highlighted",
                        (true, false) => "widget/button",
                    };
                    sunrise_client::ui::nine_slice(
                        batch,
                        atlas,
                        sprite,
                        rect[0],
                        rect[1],
                        12.0,
                        12.0,
                        u32::MAX,
                    );
                    let color = if enabled {
                        u32::MAX
                    } else {
                        rgba(160, 160, 160, 255)
                    };
                    batch.text(atlas, "+", rect[0] + 3.0, rect[1] + 2.0, color, true);
                    if let Some(clipped) = clipped {
                        sunrise_client::widgets::record(&r.action_label, clipped, enabled);
                    }
                }
                if !r.note.is_empty() {
                    batch.text(
                        atlas,
                        &r.note,
                        x,
                        y + slots.block + wells.used + 2.0,
                        rgba(224, 224, 224, 255),
                        true,
                    );
                }
                let staggered = slots.chance_lines > 1.0;
                for (k, slot_stacks) in r.slots.iter().enumerate() {
                    let Some((sx, sy)) = slots.slot_pos(k) else {
                        continue;
                    };
                    let Some((_, stack, widget_label)) =
                        slot_stacks.get(elapsed_secs % slot_stacks.len().max(1))
                    else {
                        continue;
                    };
                    self.draw_item(lp, batch, stack, x + sx + 1.0, y + sy + 1.0);
                    let chance = k
                        .checked_sub(slots.input_count)
                        .and_then(|j| r.chances[j].as_deref());
                    if let Some(text) = chance {
                        let w = HudBatch::text_width(atlas, text);
                        let line = if staggered && (k - slots.input_count) % 2 == 1 {
                            CHANCE_TEXT
                        } else {
                            0.0
                        };
                        let at = (
                            x + sx + ((SLOT - w) / 2.0).floor(),
                            y + sy + SLOT + 1.0 + line,
                        );
                        batch.text(atlas, text, at.0, at.1, rgba(255, 255, 85, 255), true);
                    }
                    let slot_rect = [x + sx, y + sy, SLOT, SLOT];
                    if clip_rect(slot_rect, vp).is_some_and(|c| inside(cursor, c)) {
                        batch.fill(
                            atlas,
                            x + sx + 1.0,
                            y + sy + 1.0,
                            16.0,
                            16.0,
                            rgba(255, 255, 255, 128),
                        );
                    }
                    if let Some(clipped) = clip_rect([x + sx + 1.0, y + sy + 1.0, 16.0, 16.0], vp) {
                        sunrise_client::widgets::record_as(
                            widget_label,
                            clipped,
                            true,
                            sunrise_client::widgets::Kind::Button,
                        );
                    }
                }
                for (j, well) in r.fluid_inputs.iter().enumerate() {
                    let (sx, sy) = wells.fluid_input(j);
                    self.draw_fluid_well(batch, well, x + sx, y + sy, vp);
                }
                for (j, well) in r.fluid_outputs.iter().enumerate() {
                    let (sx, sy) = wells.fluid_output(j);
                    self.draw_fluid_well(batch, well, x + sx, y + sy, vp);
                }
                for (j, well) in r.extra_inputs.iter().enumerate() {
                    let (sx, sy) = wells.extra_input(j);
                    self.draw_extra_well(lp, batch, well, x + sx, y + sy, vp);
                }
                for (j, well) in r.extra_outputs.iter().enumerate() {
                    let (sx, sy) = wells.extra_output(j);
                    self.draw_extra_well(lp, batch, well, x + sx, y + sy, vp);
                }
                y += recipe_h;
            }
        }
        batch.clip_since(clip_start, vp[0], vp[1], vp[0] + vp[2], vp[1] + vp[3]);
        if let Some((key, fallback)) = self.client.panel.transfer_warning {
            let warning = sunrise_game_data::lang::get_or(key, fallback);
            let lines = [(
                sunrise_game_data::text::Text::literal(warning.clone()).resolve_legacy(),
                rgba(255, 100, 100, 255),
            )];
            if let Some(rect) = self.draw_tooltip_lines(lp, batch, &lines, cursor.0, cursor.1) {
                sunrise_client::widgets::record(&warning, rect, false);
            }
        }
    }

    /// Draws a 16x16 GUI-atlas sprite multiplied by `tint`, or a flat `tint` square if absent.
    fn draw_tinted_well_icon(
        &self,
        batch: &mut HudBatch,
        sprite: Option<&str>,
        tint: u32,
        dst: [f32; 4],
    ) {
        let atlas = &self.client.gui.atlas;
        let sprite = sprite.and_then(|s| self.gui_sprite_pixels(s).map(|size| (s, size)));
        match sprite {
            Some((name, size)) => {
                self.native_sprite(batch, name, [0.0, 0.0, size[0], size[1]], dst, Some(tint));
            }
            None => {
                let [a, r, g, b] = tint.to_be_bytes();
                batch.fill(atlas, dst[0], dst[1], dst[2], dst[3], rgba(r, g, b, a));
            }
        }
    }

    /// Draws a non-clickable fluid well (slot, icon, compact amount) clipped to `vp`.
    fn draw_fluid_well(&self, batch: &mut HudBatch, well: &Well, x: f32, y: f32, vp: [f32; 4]) {
        let Some(clipped) = clip_rect([x, y, FLUID_WELL, WELL_ROW], vp) else {
            return;
        };
        let atlas = &self.client.gui.atlas;
        sunrise_client::ui::nine_slice(batch, atlas, "container/slot", x, y, 18.0, 18.0, u32::MAX);
        let dst = [x + 1.0, y + 1.0, 16.0, 16.0];
        self.draw_tinted_well_icon(batch, well.sprite.as_deref(), well.tint, dst);
        batch.text(
            atlas,
            &well.amount,
            x,
            y + SLOT + 1.0,
            rgba(224, 224, 224, 255),
            true,
        );
        sunrise_client::widgets::record_as(
            &well.label,
            clipped,
            false,
            sunrise_client::widgets::Kind::Button,
        );
    }

    /// Draws an extra well (slot, icon, hover highlight, compact amount) clipped to `vp`.
    fn draw_extra_well(
        &self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        well: &ExtraWell,
        x: f32,
        y: f32,
        vp: [f32; 4],
    ) {
        if clip_rect([x, y, FLUID_WELL, WELL_ROW], vp).is_none() {
            return;
        }
        let atlas = &self.client.gui.atlas;
        sunrise_client::ui::nine_slice(batch, atlas, "container/slot", x, y, 18.0, 18.0, u32::MAX);
        let dst = [x + 1.0, y + 1.0, 16.0, 16.0];
        match &well.kind {
            ExtraWellKind::Item {
                stack: Some(stack), ..
            } => {
                self.draw_item(lp, batch, stack, dst[0], dst[1]);
            }
            ExtraWellKind::Item { stack: None, .. } => {}
            ExtraWellKind::Fluid { sprite, tint, .. } => {
                self.draw_tinted_well_icon(batch, sprite.as_deref(), *tint, dst);
            }
            ExtraWellKind::Sprite { name, tint } => {
                let sprite = (!name.is_empty()).then_some(name.as_str());
                self.draw_tinted_well_icon(batch, sprite, *tint, dst);
            }
        }
        if well.is_clickable()
            && clip_rect([x, y, SLOT, SLOT], vp).is_some_and(|c| inside(self.client.cursor, c))
        {
            batch.fill(
                atlas,
                dst[0],
                dst[1],
                dst[2],
                dst[3],
                rgba(255, 255, 255, 128),
            );
        }
        if !well.display_amount.is_empty() {
            batch.text(
                atlas,
                &well.display_amount,
                x,
                y + SLOT + 1.0,
                rgba(224, 224, 224, 255),
                true,
            );
        }
        if well.is_clickable()
            && let Some(clipped) = clip_rect(dst, vp)
        {
            sunrise_client::widgets::record_as(
                &well.widget_label,
                clipped,
                true,
                sunrise_client::widgets::Kind::Button,
            );
        }
    }

    /// The tabs, on slots; the selected one framed.
    fn draw_recipe_tabs(
        &self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        layout: &Layout,
    ) {
        let Some(pages) = &self.client.panel.recipes else {
            return;
        };
        let selected = pages.tab;
        let atlas = &self.client.gui.atlas;
        for (i, (_, resolved)) in pages.tabs.iter().enumerate() {
            let (x, y) = tab_place(layout, i);
            sunrise_client::ui::nine_slice(
                batch,
                atlas,
                "container/slot",
                x,
                y,
                18.0,
                18.0,
                u32::MAX,
            );
            let Some((stack, tab_label)) = resolved else {
                continue;
            };
            self.draw_item(lp, batch, stack, x + 1.0, y + 1.0);
            // The selected tab: a white frame around its slot.
            if i == selected {
                let white = rgba(255, 255, 255, 255);
                batch.fill(atlas, x - 1.0, y - 1.0, SLOT + 2.0, 1.0, white);
                batch.fill(atlas, x - 1.0, y + SLOT, SLOT + 2.0, 1.0, white);
                batch.fill(atlas, x - 1.0, y, 1.0, SLOT, white);
                batch.fill(atlas, x + SLOT, y, 1.0, SLOT, white);
            }
            if inside(self.client.cursor, [x, y, SLOT, SLOT]) {
                batch.fill(
                    atlas,
                    x + 1.0,
                    y + 1.0,
                    16.0,
                    16.0,
                    rgba(255, 255, 255, 128),
                );
            }
            let rect = [x + 1.0, y + 1.0, 16.0, 16.0];
            let kind = sunrise_client::widgets::Kind::Tab(i == selected);
            sunrise_client::widgets::record_as(tab_label, rect, true, kind);
            // The kind reaches the bumpers only as a target (`key_focus::drawn_targets`).
            sunrise_client::widgets::target_as(rect, kind);
        }
    }

    /// A wheel notch `d` over the recipe pages: turns them as the arrows
    /// do (`wheel_turn`, telling the mod of a turn); false off the panel.
    pub(in crate::game::client_side) fn browser_recipes_wheel(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        layout: &Layout,
        owner: &Owner,
        d: f32,
    ) -> bool {
        let Some(pages) = self.client.panel.recipes.as_mut() else {
            return false;
        };
        let (pages_n, page, first_of_target) = {
            let page_raw = pages.page;
            let cached = pages.ensure_cached(layout);
            let pages_n = cached.slices.len();
            let page = page_raw.min(pages_n - 1);
            let Some(to) = wheel_turn(self.client.cursor, layout.area, page, pages_n, d) else {
                return false;
            };
            (pages_n, (page, to), cached.slices[to].start as u32)
        };
        let _ = pages_n;
        let (page, to) = page;
        // A stale stored page takes the clamp too, so a later longer list can't revive it.
        if let Some(p) = self.client.panel.recipes.as_mut() {
            p.page = to;
        }
        if to != page {
            self.panel_event(lp, owner, BrowserEvent::Page(first_of_target));
        }
        true
    }

    /// A press on the recipes: true when it hit one of their parts.
    pub(in crate::game::client_side) fn browser_recipes_press(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        layout: &Layout,
        owner: &Owner,
        right: bool,
    ) -> bool {
        if self.client.panel.recipes.is_none() {
            return false;
        }
        let cursor = self.client.cursor;
        let (page, pages_n, turn) = {
            let pages = self.client.panel.recipes.as_mut().expect("checked");
            let page_raw = pages.page;
            let cached = pages.ensure_cached(layout);
            let pages_n = cached.slices.len();
            let page = page_raw.min(pages_n - 1);
            let [back_arrow, forward] = layout.arrows();
            let to = if page > 0 && inside(cursor, [back_arrow.0, back_arrow.1, 12.0, 17.0]) {
                Some(page - 1)
            } else if page + 1 < pages_n && inside(cursor, [forward.0, forward.1, 12.0, 17.0]) {
                Some(page + 1)
            } else {
                None
            };
            (
                page,
                pages_n,
                to.map(|t| (t, cached.slices[t].start as u32)),
            )
        };
        let _ = (page, pages_n);
        if let Some((to, first_recipe)) = turn {
            if let Some(p) = self.client.panel.recipes.as_mut() {
                p.page = to;
            }
            self.play_audio(lp, "minecraft:ui.button.click", None, 0.25, 1.0);
            self.panel_event(lp, owner, BrowserEvent::Page(first_recipe));
            return true;
        }
        if inside(cursor, self.back_button(layout).0) {
            self.play_audio(lp, "minecraft:ui.button.click", None, 0.25, 1.0);
            self.panel_event(lp, owner, BrowserEvent::Back);
            return true;
        }
        let press_event = self.client.panel.recipes.as_ref().and_then(|pages| {
            match pages.hover_at(layout, cursor) {
                RecipeHover::Tab(tab) => pages
                    .tabs
                    .get(tab)
                    .and_then(|(_, resolved)| resolved.as_ref())
                    .map(|_| PressHit::Tab(tab as u32)),
                RecipeHover::Slot { recipe, slot } => {
                    self.recipe_slot_now(recipe, slot)
                        .map(|(stack, _, _)| PressHit::Slot {
                            recipe: recipe as u32,
                            slot: slot as u32,
                            stack: Some(stack.clone()),
                        })
                }
                RecipeHover::ExtraWell { recipe, slot, well } => {
                    well.click_payload().map(|stack| PressHit::Slot {
                        recipe: recipe as u32,
                        slot: slot as u32,
                        stack,
                    })
                }
                RecipeHover::Fluid(_) | RecipeHover::None => None,
            }
        });
        match press_event {
            Some(PressHit::Tab(tab)) => {
                self.play_audio(lp, "minecraft:ui.button.click", None, 0.25, 1.0);
                self.panel_event(lp, owner, BrowserEvent::Tab(tab));
                return true;
            }
            Some(PressHit::Slot {
                recipe,
                slot,
                stack,
            }) => {
                let event = BrowserEvent::SlotClicked {
                    recipe,
                    slot,
                    stack,
                    right,
                };
                self.panel_event(lp, owner, event);
                return true;
            }
            None => {}
        }
        if self.client.screen == super::Screen::Creative {
            return false;
        }
        let action = self.client.panel.recipes.as_ref().and_then(|pages| {
            let cached = pages.resolve_pages(layout);
            let vp = cached.viewport;
            if !inside(cursor, vp) {
                return None;
            }
            let page = pages.page.min(cached.slices.len() - 1);
            let slice = cached.slices[page];
            let room = layout.width();
            let x = layout.grid.0;
            let mut y = vp[1] - slice.scroll_y;
            for i in slice.start..slice.end {
                let h = cached.heights[i];
                if cursor.1 >= y && cursor.1 < y + h {
                    let r = &pages.recipes[i];
                    let enabled = r.action?;
                    let (ax, ay) = r.slot_layout(room).action;
                    let rect = [x + ax, y + ay, 12.0, 12.0];
                    if clip_rect(rect, vp).is_some_and(|c| inside(cursor, c)) {
                        return Some((i, enabled));
                    }
                    return None;
                }
                y += h;
            }
            None
        });
        if let Some((i, enabled)) = action {
            if enabled {
                self.play_audio(lp, "minecraft:ui.button.click", None, 0.25, 1.0);
                self.panel_event(lp, owner, BrowserEvent::Action(i as u32));
            }
            return true;
        }
        false
    }
}

enum PressHit {
    Tab(u32),
    Slot {
        recipe: u32,
        slot: u32,
        stack: Option<BrowserStack>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Water and lava keep vanilla's colours, a look's tint wins, anything else is grey.
    #[test]
    fn a_fluid_has_a_colour() {
        assert_eq!(fluid_tint("minecraft:water", None), 0xFF3F76E4);
        assert_eq!(fluid_tint("minecraft:water", Some(0xFF112233)), 0xFF112233);
        assert_eq!(fluid_tint("mymod:oil", None), 0xFF9A9A9A);
    }

    fn test_shown(
        layout: BrowserLayout,
        width: usize,
        height: usize,
        slots: usize,
        chances: Vec<Option<String>>,
    ) -> Shown {
        Shown {
            layout,
            width,
            height,
            slots: vec![Vec::new(); slots],
            chances,
            fluid_inputs: Vec::new(),
            fluid_outputs: Vec::new(),
            extra_inputs: Vec::new(),
            extra_outputs: Vec::new(),
            note: String::new(),
            action: None,
            action_label: String::new(),
        }
    }

    /// The results sit in a row after the arrow, numbered after the inputs.
    #[test]
    fn results_form_a_row_after_the_inputs() {
        let shown = test_shown(
            BrowserLayout::Single,
            1,
            1,
            4,
            vec![None, Some("25%".into()), None],
        );
        let slots = shown.slot_layout(200.0);
        assert_eq!(slots.slot_pos(0), Some((0.0, 0.0)));
        let r0 = slots.slot_pos(1).unwrap();
        let r1 = slots.slot_pos(2).unwrap();
        let r2 = slots.slot_pos(3).unwrap();
        // One has a chance, so they step wide enough for its text.
        assert_eq!((r1.0 - r0.0, r2.0 - r1.0), (CHANCE_STEP, CHANCE_STEP));
        assert_eq!(r0.1, r2.1);
        assert!(slots.action.0 > r2.0);
    }

    fn fluid(amount: u32) -> Well {
        mod_platform::__private::part_tests::game_thread();
        Well::new(&mod_api::FluidStack::new(
            mod_api::__private::fluid_key("minecraft:water").unwrap(),
            amount,
        ))
    }

    /// Inputs past the grid continue in rows under it, and the block grows with them.
    #[test]
    fn inputs_grow_the_grid_downwards() {
        let shown = test_shown(BrowserLayout::Grid, 3, 3, 16, vec![None]);
        let slots = shown.slot_layout(200.0);
        assert_eq!(slots.slot_pos(9), Some((0.0, 3.0 * SLOT)));
        assert_eq!(slots.slot_pos(14), Some((2.0 * SLOT, 4.0 * SLOT)));
        assert!(slots.block >= 5.0 * SLOT);
    }

    /// Wells sit under the slots, inputs before outputs, wrapping to the room; a chance
    /// is written under its slot, which the block has room for.
    #[test]
    fn fluid_wells_sit_under_the_slots() {
        let mut shown = test_shown(BrowserLayout::Single, 1, 1, 2, vec![Some("10%".into())]);
        shown.fluid_inputs = vec![fluid(1000); 3];
        shown.fluid_outputs = vec![fluid(250)];
        let block = shown.slot_layout(200.0).block;
        assert!(block >= SLOT + CHANCE_TEXT);
        let wells = shown.well_layout(200.0, block);
        assert!((0..shown.fluid_inputs.len()).all(|j| wells.fluid_input(j).1 >= block));
        assert!(wells.fluid_output(0).1 > wells.fluid_input(0).1);
        assert_eq!(wells.fluid_input(1).0 - wells.fluid_input(0).0, FLUID_WELL);
        assert_eq!(shown.height(200.0), block + wells.used + GAP);
        // Too narrow for three: they wrap.
        let narrow_block = shown.slot_layout(2.0 * FLUID_WELL).block;
        let wrapped = shown.well_layout(2.0 * FLUID_WELL, narrow_block);
        assert_eq!(
            wrapped.fluid_input(2),
            (0.0, wrapped.fluid_input(0).1 + WELL_ROW)
        );
        shown.fluid_inputs.clear();
        shown.fluid_outputs.clear();
        assert_eq!(shown.well_layout(200.0, block).used, 0.0);
    }

    fn sprite_well(name: &str, tint: u32, amount: i64, unit: &str, tip: &[&str]) -> ExtraWell {
        let items = sunrise_items::items::Items::default();
        ExtraWell::new(
            &items,
            &BrowserWell {
                icon: BrowserWellIcon::Sprite {
                    name: name.into(),
                    tint,
                },
                amount,
                unit: unit.into(),
                tooltip: tip
                    .iter()
                    .map(|line| mod_api::Text::literal(*line))
                    .collect(),
            },
        )
    }

    /// Extra wells flow beside fluid wells, number clicks after results, and build tooltips once.
    #[test]
    fn extra_wells_flow_with_fluids_and_number_clicks_after_results() {
        let oxygen = sprite_well(
            "mekanism:gui/chemical/oxygen",
            0xFF6CE2FF,
            100,
            "mB",
            &["Oxygen", "100 mB"],
        );
        let bare = sprite_well("mekanism:gui/chemical/hydrogen", 0xFFFFFFFF, 50, "", &[]);
        let mut shown = test_shown(BrowserLayout::Single, 1, 1, 3, vec![None]);
        shown.fluid_inputs = vec![fluid(1000)];
        shown.extra_inputs = vec![oxygen.clone(), bare.clone()];
        shown.extra_outputs = vec![sprite_well(
            "mekanism:gui/chemical/water_vapor",
            0xFFD0E8FF,
            200,
            "mB",
            &[],
        )];
        let block = shown.slot_layout(200.0).block;
        let wells = shown.well_layout(200.0, block);
        // Extra inputs continue on the same row right after the fluid input.
        assert_eq!(wells.extra_input(0).1, wells.fluid_input(0).1);
        assert_eq!(wells.extra_input(0).0 - wells.fluid_input(0).0, FLUID_WELL);
        // Extra outputs start on the next row below the inputs.
        assert!(wells.extra_output(0).1 > wells.extra_input(0).1);
        assert_eq!(shown.height(200.0), block + wells.used + GAP);
        // Click indices come after the 3 item/result slots: 3, 4, then output 5.
        assert_eq!(shown.extra_input_slot(0), 3);
        assert_eq!(shown.extra_input_slot(1), 4);
        assert_eq!(shown.extra_output_slot(0), 5);
        // Amounts, tooltips, and non-item click payloads.
        assert_eq!(oxygen.display_amount, "100 mB");
        assert_eq!(oxygen.full_amount, "100 mB");
        assert!(oxygen.widget_label.starts_with("Oxygen "));
        assert_eq!(oxygen.click_payload(), Some(None));
        match oxygen.hover_tooltip() {
            Some(BrowserTooltip::Lines(lines)) => {
                assert_eq!(lines.len(), 2);
                assert_eq!(lines[0].0.plain(), "Oxygen");
                assert_eq!(lines[1].0.plain(), "100 mB");
            }
            other => panic!("expected custom tooltip lines, got {other:?}"),
        }
        assert_eq!(bare.display_amount, "50");
        match bare.hover_tooltip() {
            Some(BrowserTooltip::Text(text)) => assert_eq!(text, "50"),
            other => panic!("expected amount tooltip text, got {other:?}"),
        }
    }

    /// Large amounts abbreviate cleanly within the well width while hover keeps the exact value.
    #[test]
    fn large_well_amounts_fit_well_width_and_keep_exact_hover_tooltip() {
        let cases = [
            (16_000i64, "mB", "16k mB", "16000 mB"),
            (1_500_000, "FE", "1.5M FE", "1500000 FE"),
            (2_500_000_000, "FE", "2.5G FE", "2500000000 FE"),
            (999_500, "FE", "1M FE", "999500 FE"),
            (i64::MAX, "FE", "9.2E FE", "9223372036854775807 FE"),
            (i64::MIN, "FE", "-9.2E FE", "-9223372036854775808 FE"),
            (-999_000_000, "FE", "-999MFE", "-999000000 FE"),
        ];
        for (amount, unit, expected_display, expected_full) in cases {
            let well = sprite_well("mod:energy", 0xFFFFFFFF, amount, unit, &[]);
            assert_eq!(well.display_amount, expected_display);
            assert_eq!(well.full_amount, expected_full);
            assert!(
                approx_text_width(&well.display_amount) <= WELL_LABEL_MAX_WIDTH,
                "{:?} exceeded well width",
                well.display_amount
            );
            match well.hover_tooltip() {
                Some(BrowserTooltip::Text(text)) => assert_eq!(text, expected_full),
                other => panic!("expected exact tooltip {expected_full:?}, got {other:?}"),
            }
        }
        // Long custom units also clip within the well width while hover stays exact.
        let long_unit = sprite_well("mod:custom", 0xFFFFFFFF, 500, "superlongunit", &[]);
        assert!(approx_text_width(&long_unit.display_amount) <= WELL_LABEL_MAX_WIDTH);
        assert!(long_unit.display_amount.ends_with("..."));
        assert_eq!(long_unit.full_amount, "500 superlongunit");
        // Regular fluid wells also fit huge amounts inside the well width.
        let huge_fluid = fluid(2_500_000);
        assert_eq!(huge_fluid.amount, "2.5M mB");
        assert!(approx_text_width(&huge_fluid.amount) <= WELL_LABEL_MAX_WIDTH);
        assert!(huge_fluid.label.contains("2500000 mB"));
    }

    /// Zero amounts are omitted across all extra well icons and units.
    #[test]
    fn zero_well_amounts_are_omitted_for_all_units_and_icons() {
        mod_platform::__private::part_tests::game_thread();
        let items = sunrise_items::items::Items::default();
        let sprite_fe = sprite_well("mod:energy", 0xFFFFFFFF, 0, "FE", &[]);
        assert!(sprite_fe.full_amount.is_empty());
        assert!(sprite_fe.display_amount.is_empty());
        assert!(sprite_fe.hover_tooltip().is_none());

        let fluid_zero = ExtraWell::new(
            &items,
            &BrowserWell {
                icon: BrowserWellIcon::Fluid(mod_api::FluidStack::new(
                    mod_api::__private::fluid_key("minecraft:water").unwrap(),
                    0,
                )),
                amount: 0,
                unit: String::new(),
                tooltip: Vec::new(),
            },
        );
        assert!(fluid_zero.full_amount.is_empty());
        assert!(fluid_zero.display_amount.is_empty());

        let fluid_zero_unit = ExtraWell::new(
            &items,
            &BrowserWell {
                icon: BrowserWellIcon::Fluid(mod_api::FluidStack::new(
                    mod_api::__private::fluid_key("minecraft:water").unwrap(),
                    0,
                )),
                amount: 0,
                unit: "mB".into(),
                tooltip: Vec::new(),
            },
        );
        assert!(fluid_zero_unit.full_amount.is_empty());
        assert!(fluid_zero_unit.display_amount.is_empty());
    }

    /// Unresolved `WellIcon::Item` emits no click payload; truncated extra lists use kept lengths.
    #[test]
    fn unresolved_item_well_does_not_emit_slot_clicked_and_truncated_lists_use_kept_indices() {
        mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
        mod_api::__private::resolve_items(["minecraft:stone", "missing:panel_item"]).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(
            root.join("items.json"),
            r#"{"minecraft:stone": {"minecraft:max_stack_size": 64}}"#,
        )
        .unwrap();
        let defaults = sunrise_world::item_defaults::read(root).unwrap();
        let items = sunrise_items::items::Items::catalog(
            root,
            &sunrise_world::loot::PackOverlay::NONE,
            &defaults,
        )
        .unwrap();
        let known = BrowserStack {
            item: mod_api::__private::item_key("minecraft:stone").unwrap(),
            count: 1,
            components: String::new(),
        };
        let unknown = BrowserStack {
            item: mod_api::__private::item_key("missing:panel_item").unwrap(),
            count: 1,
            components: String::new(),
        };
        let resolved_well = ExtraWell::new(
            &items,
            &BrowserWell {
                icon: BrowserWellIcon::Item(known.clone()),
                amount: 1,
                unit: String::new(),
                tooltip: Vec::new(),
            },
        );
        assert!(resolved_well.is_clickable());
        assert_eq!(resolved_well.click_payload(), Some(Some(known)));
        assert!(resolved_well.pointed_item().is_some());

        let unresolved_well = ExtraWell::new(
            &items,
            &BrowserWell {
                icon: BrowserWellIcon::Item(unknown),
                amount: 1,
                unit: String::new(),
                tooltip: Vec::new(),
            },
        );
        assert!(!unresolved_well.is_clickable());
        assert_eq!(unresolved_well.click_payload(), None);
        assert!(unresolved_well.pointed_item().is_none());
        assert!(unresolved_well.hover_tooltip().is_none());

        // Truncated >8 extra_inputs keep 8 entries, so extra_outputs start at slots + results + 8.
        let page = RecipePage::new(
            "Truncated",
            Vec::new(),
            0,
            vec![BrowserRecipe {
                layout: BrowserLayout::Single,
                width: 1,
                height: 1,
                slots: vec![Vec::new(); 2],
                results: vec![BrowserResult {
                    stacks: Vec::new(),
                    chance: None,
                }],
                fluid_inputs: Vec::new(),
                fluid_outputs: Vec::new(),
                extra_inputs: vec![
                    BrowserWell {
                        icon: BrowserWellIcon::Sprite {
                            name: "mod:in".into(),
                            tint: 0xFFFFFFFF,
                        },
                        amount: 10,
                        unit: "mB".into(),
                        tooltip: Vec::new(),
                    };
                    12
                ],
                extra_outputs: vec![BrowserWell {
                    icon: BrowserWellIcon::Sprite {
                        name: "mod:out".into(),
                        tint: 0xFFFFFFFF,
                    },
                    amount: 20,
                    unit: "mB".into(),
                    tooltip: Vec::new(),
                }],
                note: String::new(),
                action: None,
            }],
        )
        .unwrap();
        assert_eq!(page.recipes[0].extra_inputs.len(), WELLS);
        let mut shown = test_shown(BrowserLayout::Single, 1, 1, 3, vec![None]);
        shown.extra_inputs = (0..WELLS)
            .map(|_| sprite_well("mod:in", 0xFFFFFFFF, 10, "mB", &[]))
            .collect();
        shown.extra_outputs = vec![sprite_well("mod:out", 0xFFFFFFFF, 20, "mB", &[])];
        assert_eq!(shown.extra_output_slot(0), 3 + WELLS);
    }

    /// A tall single recipe splits into slices so every well is reachable and clipped above search.
    #[test]
    fn tall_single_recipe_splits_across_slices_so_every_well_is_reachable_within_viewport() {
        let mut tall = test_shown(BrowserLayout::Single, 1, 1, 2, vec![None]);
        tall.fluid_inputs = vec![fluid(1000); WELLS];
        tall.fluid_outputs = vec![fluid(500); WELLS];
        tall.extra_inputs = (0..WELLS)
            .map(|i| sprite_well("mod:in", 0xFFFFFFFF, (i + 1) as i64 * 100, "mB", &[]))
            .collect();
        tall.extra_outputs = (0..WELLS)
            .map(|i| sprite_well("mod:out", 0xFFFFFFFF, (i + 1) as i64 * 50, "FE", &[]))
            .collect();
        let mut pages = Pages {
            title: "Tall".into(),
            fitted_title: None,
            tabs: Vec::new(),
            tab: 0,
            recipes: vec![tall],
            page: 0,
            since: Instant::now(),
            font_epoch: 0,
            has_extra_wells: true,
            has_fluid_wells: true,
            cache: None,
        };
        // Short, narrow viewport: 5 columns (90 px wide -> 2 wells/row), 60 px viewport height.
        let layout = Layout::test_layout((200.0, 28.0), 5, 110.0);
        let cached = CachedPages::build(&pages, &layout);
        let vp = cached.viewport;
        assert!(
            cached.slices.len() > 1,
            "expected multiple slices for tall recipe"
        );
        assert!(vp[1] + vp[3] <= layout.search[1] - 4.0);

        let room = layout.width();
        let slots = pages.recipes[0].slot_layout(room);
        let wells = pages.recipes[0].well_layout(room, slots.block);
        let mut reached_extra_in = [false; WELLS];
        let mut reached_extra_out = [false; WELLS];
        pages.cache = Some(cached);
        let slices_len = pages.cache.as_ref().unwrap().slices.len();

        for p in 0..slices_len {
            pages.page = p;
            // Pointer over the search box never hits any well on any slice.
            assert!(matches!(
                pages.hover_at(&layout, (layout.grid.0 + 4.0, layout.search[1] + 2.0)),
                RecipeHover::None
            ));
            let slice = pages.cache.as_ref().unwrap().slices[p];
            let base_y = vp[1] - slice.scroll_y;
            for j in 0..WELLS {
                let (sx, sy) = wells.extra_input(j);
                let wy = base_y + sy;
                if wy >= vp[1] && wy + WELL_ROW <= vp[1] + vp[3] {
                    let hit = pages.hover_at(&layout, (layout.grid.0 + sx + 4.0, wy + 4.0));
                    assert!(matches!(
                        hit,
                        RecipeHover::ExtraWell { recipe: 0, slot, .. }
                            if slot == pages.recipes[0].extra_input_slot(j)
                    ));
                    reached_extra_in[j] = true;
                }
                let (ox, oy) = wells.extra_output(j);
                let owy = base_y + oy;
                if owy >= vp[1] && owy + WELL_ROW <= vp[1] + vp[3] {
                    let hit = pages.hover_at(&layout, (layout.grid.0 + ox + 4.0, owy + 4.0));
                    assert!(matches!(
                        hit,
                        RecipeHover::ExtraWell { recipe: 0, slot, .. }
                            if slot == pages.recipes[0].extra_output_slot(j)
                    ));
                    reached_extra_out[j] = true;
                }
            }
        }
        assert!(reached_extra_in.into_iter().all(|ok| ok));
        assert!(reached_extra_out.into_iter().all(|ok| ok));
    }

    /// In a panel too narrow for the action beside the results, it goes under
    /// them, past their chance line; the block has room for it.
    #[test]
    fn a_fallback_action_sits_below_the_chance_line() {
        let mut shown = test_shown(BrowserLayout::Single, 1, 1, 2, vec![Some("25%".into())]);
        shown.action = Some(true);
        let slots = shown.slot_layout(72.0);
        let result = slots.slot_pos(1).unwrap();
        // The chance is written from one pixel under the slot, CHANCE_TEXT tall.
        assert!(
            slots.action.1 >= result.1 + SLOT + CHANCE_TEXT,
            "{:?} under {result:?}",
            slots.action
        );
        assert!(slots.block >= slots.action.1 + 12.0);
    }

    #[test]
    fn an_unresolved_fluid_uses_the_unknown_label() {
        let well = Well::new(&mod_api::FluidStack {
            fluid: mod_api::FluidIdentity::of_name("missing:panel_fluid").unwrap(),
            amount: 250,
            components: None,
        });
        assert!(well.label.contains("250 mB"));
        assert!(!well.label.contains("Panel Fluid"));
    }

    /// A well's texts are made once: its amount and its name, which falls back
    /// to the prettified path.
    #[test]
    fn a_well_names_its_fluid_and_amount() {
        mod_platform::__private::part_tests::game_thread();
        let well = Well::new(&mod_api::FluidStack::new(
            mod_api::__private::fluid_key("test:potion").unwrap(),
            250,
        ));
        assert_eq!(well.amount, "250 mB");
        assert_eq!(well.label, "Potion 250 mB");
        assert_eq!(well.tint, 0xFF9A9A9A);
    }

    /// Too narrow for the wide step, results with chances sit slot to slot and
    /// write every other chance a line lower; the block and a fallback action
    /// make room for both lines.
    #[test]
    fn narrow_results_stagger_their_chances() {
        let mut shown = test_shown(
            BrowserLayout::Single,
            1,
            1,
            4,
            vec![None, Some("25%".into()), Some("12.5%".into())],
        );
        shown.action = Some(true);
        let narrow = shown.slot_layout(100.0);
        assert_eq!((narrow.result_step, narrow.chance_lines), (SLOT, 2.0));
        assert_eq!(
            narrow.slot_pos(2).unwrap().0 - narrow.slot_pos(1).unwrap().0,
            SLOT
        );
        let r2 = narrow.slot_pos(3).unwrap();
        assert!(narrow.action.1 >= r2.1 + SLOT + 2.0 * CHANCE_TEXT);
        assert!(narrow.block >= r2.1 + SLOT + 2.0 * CHANCE_TEXT);
        let wide = shown.slot_layout(200.0);
        assert_eq!((wide.result_step, wide.chance_lines), (CHANCE_STEP, 1.0));
    }

    /// Without a chance the results sit slot to slot, as a crafting result does.
    #[test]
    fn results_without_chances_step_by_a_slot() {
        let shown = test_shown(BrowserLayout::Single, 1, 1, 3, vec![None, None]);
        let slots = shown.slot_layout(200.0);
        assert_eq!(
            slots.slot_pos(2).unwrap().0 - slots.slot_pos(1).unwrap().0,
            SLOT
        );
    }

    #[test]
    fn chance_and_fluid_names_read_well() {
        assert_eq!(chance_text(25.0), "25%");
        assert_eq!(chance_text(12.5), "12.5%");
    }

    /// Pagination cache reuses slices for an unchanged layout and rebuilds on resize.
    #[test]
    fn pagination_cache_reuses_same_layout_and_rebuilds_on_resize() {
        let mut pages = Pages {
            title: "Cache".into(),
            fitted_title: None,
            tabs: Vec::new(),
            tab: 0,
            recipes: (0..10)
                .map(|_| test_shown(BrowserLayout::Single, 1, 1, 2, vec![None]))
                .collect(),
            page: 0,
            since: Instant::now(),
            font_epoch: 0,
            has_extra_wells: false,
            has_fluid_wells: false,
            cache: None,
        };
        let layout_a = Layout::test_layout((200.0, 28.0), 8, 120.0);
        let ptr_first = pages.ensure_cached(&layout_a).slices.as_ptr();
        let count_a = pages.ensure_cached(&layout_a).slices.len();
        assert!(matches!(
            pages.resolve_pages(&layout_a),
            ResolvedPages::Cached(_)
        ));
        // Second call with identical layout reuses the exact same cached allocation.
        assert_eq!(pages.ensure_cached(&layout_a).slices.as_ptr(), ptr_first);
        // Resizing the panel invalidates and updates the cache.
        let layout_b = Layout::test_layout((200.0, 28.0), 8, 260.0);
        assert!(matches!(
            pages.resolve_pages(&layout_b),
            ResolvedPages::Built(_)
        ));
        let count_b = pages.ensure_cached(&layout_b).slices.len();
        assert!(count_b < count_a);
    }
}
