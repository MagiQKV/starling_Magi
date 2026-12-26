//! Crafting a recipe straight into the inventory with a controller (Sunrise's own;
//! docs/controllers.md): LT + A crafts once, and with both still held past the repeat delay it
//! goes on until either is let go, the items run out or the inventory is full.
//!
//! Each craft is what a player does by hand with the recipe book, one request at a time: the
//! recipe placed (`ClientHost::place_recipe`), its result quick-moved
//! (`MenuRef::click` with `MenuClick::QuickMove`), and whatever stays in the grid, remainders
//! included, quick-moved back. The next request waits for the server's answer to the last one,
//! so the items are always the server's.
use crate::gamepad::{Button, Edges, PadSettings};
use mod_api::{ClientHost, ItemStack, MenuClick, MenuRef};
use std::time::{Duration, Instant};

/// How long a request waits for the server's answer before the craft ends.
const ANSWER_WAIT: Duration = Duration::from_secs(2);
/// The gap between any two requests to someone else's server: one a game tick (50 ms) at most,
/// so a held craft never sends faster than the game ticks.
const REQUEST_GAP: Duration = Duration::from_millis(50);
/// The gap between two placements on any server but the window's own. Paper's default
/// `packet-limiter` drops a `ServerboundPlaceRecipePacket` beyond 5 a second averaged over 4
/// seconds. One every 250 ms is 4 a second, under it.
const PLACE_GAP: Duration = Duration::from_millis(250);
/// The most crafts one craft makes: a full inventory of stacks, one item a craft.
const MOST_CRAFTS: u32 = 36 * 64;

/// Lightweight stack summary for the direct-craft state machine, decoupled from registry handles
/// so unit tests can drive every edge case without booting a game instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CraftStack {
    pub(crate) item: String,
    pub(crate) count: u32,
    pub(crate) components_key: String,
}

impl CraftStack {
    pub(crate) fn from_api(host: &dyn ClientHost, stack: &ItemStack) -> Self {
        let item = stack.item().id(host).unwrap_or("").to_owned();
        let components_key = host.item_to_json(Some(stack)).unwrap_or_default();
        Self {
            item,
            count: stack.count(),
            components_key,
        }
    }

    fn same_item_same_components(&self, other: &Self) -> bool {
        self.item == other.item && self.components_key == other.components_key
    }
}

/// What the last request is waiting to see.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Answer {
    /// The recipe placed: a result shows.
    Placed,
    /// The result moved: the slot is empty and the inventory holds this many of the item.
    Moved { item: String, total: u32 },
    /// This many items were in this grid cell: fewer are now.
    Returned { cell: usize, count: u32 },
    /// The grid is empty: the old result goes.
    NoResult,
}

/// The next thing to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Wait,
    Stop,
    Place,
    MoveResult,
    Return(usize),
}

/// The open menu as the client last heard it from the server.
struct Seen<'a> {
    grid: &'a [Option<CraftStack>],
    result: Option<&'a CraftStack>,
    /// What the recipe makes.
    recipe_results: &'a [CraftStack],
    inventory: &'a [Option<CraftStack>],
    craftable: bool,
    max_stack: &'a dyn Fn(&CraftStack) -> u32,
}

impl Seen<'_> {
    /// `result` is what the recipe makes. Item and count only: a recipe can pass its input's
    /// components on to its result (`TransmuteRecipe`), so those can differ from the book's.
    fn makes(&self, result: &CraftStack) -> bool {
        self.recipe_results
            .iter()
            .any(|made| made.item == result.item && made.count == result.count)
    }

    fn count_of(&self, item: &str) -> u32 {
        self.inventory
            .iter()
            .flatten()
            .filter(|s| s.item == item)
            .map(|s| s.count)
            .sum()
    }

    /// How many of `stack` fit in the inventory (`moveItemStackTo`).
    fn room_for(&self, stack: &CraftStack) -> u32 {
        let max = (self.max_stack)(stack);
        self.inventory
            .iter()
            .map(|slot| match slot {
                None => max,
                Some(s) if s.same_item_same_components(stack) => max.saturating_sub(s.count),
                Some(_) => 0,
            })
            .sum()
    }
}

/// A crafting book's recipe by what stays the same when the book is rebuilt: its recipe id and
/// its display id (`RecipeDisplayId`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecipeKey {
    pub(crate) id: String,
    pub(crate) display: i32,
}

/// A craft under way.
pub(crate) struct DirectCraft {
    pub(crate) recipe: RecipeKey,
    /// The open menu handle it started in (None in pure unit tests).
    menu: Option<MenuRef>,
    /// The grid's size it started with: another one ends it.
    cells: usize,
    /// Expected results of the recipe when started.
    recipe_results: Vec<CraftStack>,
    /// The crafts the presses asked for, and the crafts made.
    asked: u32,
    done: u32,
    /// Both buttons are still down from the press: past `repeat_at` it keeps crafting.
    holding: bool,
    repeat_at: Instant,
    /// The grid holds the recipe this craft placed, so its result is the craft's to take.
    placed: bool,
    answer: Option<(Answer, Instant)>,
    next_request: Instant,
    /// The gap kept after every request: `REQUEST_GAP` on someone else's server, else none.
    request_gap: Duration,
    next_place: Instant,
    /// The gap kept after every placement: `PLACE_GAP` on any server but the window's own.
    place_gap: Duration,
}

impl DirectCraft {
    fn new(
        recipe: RecipeKey,
        menu: Option<MenuRef>,
        cells: usize,
        recipe_results: Vec<CraftStack>,
        repeat_at: Instant,
        now: Instant,
    ) -> Self {
        Self {
            recipe,
            menu,
            cells,
            recipe_results,
            asked: 1,
            done: 0,
            holding: true,
            repeat_at,
            placed: false,
            answer: None,
            next_request: now,
            request_gap: Duration::ZERO,
            next_place: now,
            place_gap: Duration::ZERO,
        }
    }

    /// A button of the press came up: what was asked for still gets made, and no more.
    pub(crate) fn let_go(&mut self) {
        self.holding = false;
    }

    /// The end of a craft while the server can still answer: no new craft starts, the one in
    /// flight finishes, and `step` returns the grid before it says `Stop`.
    pub(crate) fn stop(&mut self) {
        self.holding = false;
        let in_flight = self.placed || matches!(self.answer, Some((Answer::Placed, _)));
        self.asked = self.done + u32::from(in_flight);
    }

    /// The server said the placement it was asked for can't be made: nothing's in flight.
    pub(crate) fn refused(&mut self) {
        if matches!(self.answer, Some((Answer::Placed, _))) {
            self.answer = None;
        }
        self.stop();
    }

    /// LT + A on this recipe again before the last has finished: one more, on the same footing as
    /// the first, and still one request at a time.
    pub(crate) fn again(&mut self, repeat_at: Instant) {
        self.asked = self.asked.saturating_add(1);
        self.holding = true;
        self.repeat_at = repeat_at;
    }

    /// The next step, and the gaps it leaves before the next request and placement.
    fn step(&mut self, seen: &Seen, now: Instant) -> Step {
        let step = self.next_step(seen, now);
        if step != Step::Wait {
            self.next_request = now + self.request_gap;
        }
        if step == Step::Place {
            self.next_place = now + self.place_gap;
        }
        step
    }

    fn next_step(&mut self, seen: &Seen, now: Instant) -> Step {
        if let Some((answer, deadline)) = &self.answer {
            let answered = match answer {
                Answer::Placed => seen.result.is_some(),
                Answer::Moved { item, total } => {
                    seen.result.is_none() && seen.count_of(item) >= *total
                }
                Answer::Returned { cell, count } => {
                    let left = seen.grid.get(*cell).and_then(Option::as_ref);
                    left.map_or(0, |s| s.count) < *count
                }
                Answer::NoResult => seen.result.is_none(),
            };
            if !answered {
                return if now >= *deadline {
                    Step::Stop
                } else {
                    Step::Wait
                };
            }
            match answer {
                Answer::Placed => self.placed = true,
                Answer::Moved { .. } => {
                    self.placed = false;
                    self.done += 1;
                }
                Answer::Returned { .. } | Answer::NoResult => {}
            }
            self.answer = None;
        }
        if now < self.next_request {
            return Step::Wait;
        }
        let deadline = now + ANSWER_WAIT;
        if self.placed {
            let Some(result) = seen.result else {
                return Step::Stop;
            };
            if !seen.makes(result) {
                return Step::Stop;
            }
            if seen.room_for(result) >= result.count {
                let total = seen.count_of(&result.item) + result.count;
                let item = result.item.clone();
                self.answer = Some((Answer::Moved { item, total }, deadline));
                return Step::MoveResult;
            }
            // No room: what was placed goes back, and that's the end of it.
            self.placed = false;
            self.stop();
        }
        // What's in the grid leaves first (a quick move drops nothing), so the place below can't
        // send it to `clearGrid`, which a creative player's menu may throw away.
        if let Some((cell, stack)) = seen
            .grid
            .iter()
            .enumerate()
            .find_map(|(i, s)| s.as_ref().map(|s| (i, s)))
        {
            if seen.room_for(stack) == 0 {
                return Step::Stop;
            }
            let count = stack.count;
            self.answer = Some((Answer::Returned { cell, count }, deadline));
            return Step::Return(cell);
        }
        if seen.result.is_some() {
            self.answer = Some((Answer::NoResult, deadline));
            return Step::Wait;
        }
        let asked = self.done < self.asked;
        if (!asked && !self.holding) || self.done >= MOST_CRAFTS || !seen.craftable {
            return Step::Stop;
        }
        if (!asked && now < self.repeat_at) || now < self.next_place {
            return Step::Wait;
        }
        self.answer = Some((Answer::Placed, deadline));
        Step::Place
    }
}

/// Layout of an open crafting screen's menu: `(menu, grid_cells, inv_start_slot)`.
/// - `InventoryMenu` (`kind == None`, 46 slots): slot 0 = result, 1..=4 = grid (4), 9..45 = player inv.
/// - `CraftingMenu` (`kind == Some("minecraft:crafting")`, 46 slots): slot 0 = result, 1..=9 = grid (9), 10..46 = player inv.
pub(crate) fn crafting_menu_layout(host: &dyn ClientHost) -> Option<(MenuRef, usize, usize)> {
    if host.observed_screen_id().map(|s| s.id).as_deref() != Some("inventory") {
        return None;
    }
    let player = host.local_player()?;
    let menu = player.container_menu(host)?;
    let count = menu.slot_count(host)?;
    match menu.kind(host)?.as_deref() {
        None if count >= 45 => Some((menu, 4, 9)),
        Some("minecraft:crafting") if count >= 46 => Some((menu, 9, 10)),
        _ => None,
    }
}

/// Direct crafting on an external server is opt-in unless this world was discovered over LAN.
fn direct_craft_elsewhere(host: &dyn ClientHost) -> bool {
    host.client_session()
        .client_server()
        .is_some_and(|s| !s.integrated_local && !s.is_lan)
}

/// Whether direct crafting is allowed where the player is.
pub(crate) fn direct_craft_allowed(host: &dyn ClientHost, settings: &PadSettings) -> bool {
    host.client_session().client_server().is_some()
        && (!direct_craft_elsewhere(host) || settings.craft_on_servers)
}

/// Whether the pad can direct-craft right now (used for the inventory guide hint).
pub(crate) fn direct_craft_usable(
    host: &dyn ClientHost,
    settings: &PadSettings,
    in_use: bool,
) -> bool {
    if !in_use || !direct_craft_allowed(host, settings) {
        return false;
    }
    let Some((menu, _, _)) = crafting_menu_layout(host) else {
        return false;
    };
    menu.carried(host).is_some_and(|c| c.is_none())
}

/// Whether this press is another LT + A on the running craft's recipe.
pub(crate) fn direct_craft_takes_press(
    host: &dyn ClientHost,
    edges: &Edges,
    craft: Option<&DirectCraft>,
    button: Button,
) -> bool {
    if button != Button::South || !edges.is_held(Button::LeftTrigger) {
        return false;
    }
    let Some(craft) = craft else {
        return false;
    };
    if crafting_menu_layout(host).is_none() {
        return false;
    }
    host.recipe_book()
        .and_then(|rb| rb.hovered)
        .is_some_and(|entry| entry.id == craft.recipe.id && entry.book_id == craft.recipe.display)
}

/// LT + A on a hovered recipe: start a craft or queue one more on the running craft.
pub(crate) fn direct_craft_start(
    host: &dyn ClientHost,
    settings: &PadSettings,
    slot: &mut Option<DirectCraft>,
) -> bool {
    let Some(entry) = host.recipe_book().and_then(|rb| rb.hovered) else {
        return false;
    };
    let recipe = RecipeKey {
        id: entry.id.clone(),
        display: entry.book_id,
    };
    let now = Instant::now();
    let repeat_at = now + Duration::from_secs_f32(settings.repeat_delay);
    if let Some(craft) = slot.as_mut() {
        if craft.recipe != recipe {
            return false;
        }
        craft.again(repeat_at);
        return true;
    }
    let Some((menu, cells, _)) = crafting_menu_layout(host) else {
        return false;
    };
    if menu.carried(host).is_none_or(|c| c.is_some())
        || !direct_craft_allowed(host, settings)
        || !entry.craftable
    {
        return false;
    }
    let recipe_results: Vec<CraftStack> = entry
        .results
        .iter()
        .map(|s| CraftStack::from_api(host, s))
        .collect();
    let mut craft = DirectCraft::new(recipe, Some(menu), cells, recipe_results, repeat_at, now);
    if direct_craft_elsewhere(host) {
        craft.request_gap = REQUEST_GAP;
    }
    if host
        .client_session()
        .client_server()
        .is_some_and(|s| !s.integrated_local)
    {
        craft.place_gap = PLACE_GAP;
    }
    *slot = Some(craft);
    true
}

/// Advance the running direct craft by one poll step.
pub(crate) fn direct_craft_poll(
    host: &mut dyn ClientHost,
    edges: &Edges,
    slot: &mut Option<DirectCraft>,
) {
    let Some(mut craft) = slot.take() else {
        return;
    };
    let Some((menu, cells, inv_start)) = crafting_menu_layout(host) else {
        return;
    };
    if craft.menu != Some(menu) || cells != craft.cells {
        return;
    }
    if menu.carried(host).is_some_and(|c| c.is_some()) {
        craft.stop();
    }
    if !edges.is_held(Button::South) || !edges.is_held(Button::LeftTrigger) {
        craft.let_go();
    }
    let hovered = host.recipe_book().and_then(|rb| rb.hovered);
    let craftable = match &hovered {
        Some(entry) if entry.id == craft.recipe.id && entry.book_id == craft.recipe.display => {
            entry.craftable
        }
        _ => true,
    };
    let result_api = menu.slot(host, 0).flatten();
    let result = result_api.as_ref().map(|s| CraftStack::from_api(host, s));
    let grid: Vec<Option<CraftStack>> = (0..cells)
        .map(|i| {
            menu.slot(host, 1 + i)
                .flatten()
                .map(|s| CraftStack::from_api(host, &s))
        })
        .collect();
    let inventory: Vec<Option<CraftStack>> = (0..36)
        .map(|i| {
            menu.slot(host, inv_start + i)
                .flatten()
                .map(|s| CraftStack::from_api(host, &s))
        })
        .collect();
    let max_stack = |s: &CraftStack| -> u32 {
        mod_api::Identifier::parse(&s.item)
            .ok()
            .and_then(|id| host.item_key(&id))
            .and_then(|key| host.max_stack_size(key))
            .unwrap_or(64)
    };
    let now = Instant::now();
    let results_snapshot = craft.recipe_results.clone();
    let step = craft.step(
        &Seen {
            grid: &grid,
            result: result.as_ref(),
            recipe_results: &results_snapshot,
            inventory: &inventory,
            craftable,
            max_stack: &max_stack,
        },
        now,
    );
    match step {
        Step::Wait => {}
        Step::Stop => return,
        Step::Place => {
            if host.place_recipe(craft.recipe.display, false).is_err() {
                craft.refused();
            }
        }
        Step::MoveResult => {
            if !menu.click(host, &[MenuClick::QuickMove { slot: 0 }]) {
                craft.stop();
            }
        }
        Step::Return(cell) => {
            if !menu.click(host, &[MenuClick::QuickMove { slot: 1 + cell }]) {
                craft.stop();
            }
        }
    }
    *slot = Some(craft);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stack(item: &str, count: u32) -> Option<CraftStack> {
        Some(CraftStack {
            item: item.to_owned(),
            count,
            components_key: String::new(),
        })
    }

    struct Menu {
        grid: Vec<Option<CraftStack>>,
        result: Option<CraftStack>,
        recipe_results: Vec<CraftStack>,
        inventory: Vec<Option<CraftStack>>,
        craftable: bool,
    }

    impl Menu {
        fn new(inventory: Vec<Option<CraftStack>>) -> Self {
            Self {
                grid: vec![None; 4],
                result: None,
                recipe_results: vec![
                    stack("minecraft:oak_planks", 4).unwrap(),
                    stack("minecraft:stick", 4).unwrap(),
                    stack("minecraft:cake", 1).unwrap(),
                ],
                inventory,
                craftable: true,
            }
        }

        fn step(&self, craft: &mut DirectCraft, now: Instant) -> Step {
            let max_stack = |s: &CraftStack| {
                if s.item == "minecraft:bucket" { 16 } else { 64 }
            };
            craft.step(
                &Seen {
                    grid: &self.grid,
                    result: self.result.as_ref(),
                    recipe_results: &self.recipe_results,
                    inventory: &self.inventory,
                    craftable: self.craftable,
                    max_stack: &max_stack,
                },
                now,
            )
        }
    }

    fn tap(now: Instant) -> DirectCraft {
        let mut craft = held(now, now);
        craft.let_go();
        craft
    }

    fn held(repeat_at: Instant, now: Instant) -> DirectCraft {
        let recipe = RecipeKey {
            id: "minecraft:stick".into(),
            display: 0,
        };
        DirectCraft::new(recipe, None, 4, Vec::new(), repeat_at, now)
    }

    fn make_one(menu: &mut Menu, craft: &mut DirectCraft, total: u32, now: Instant) {
        assert_eq!(menu.step(craft, now), Step::Place);
        menu.result = stack("minecraft:stick", 4);
        assert_eq!(menu.step(craft, now), Step::MoveResult);
        menu.result = None;
        menu.inventory[0] = stack("minecraft:stick", total);
    }

    #[test]
    fn nothing_goes_out_until_the_server_answers() {
        let now = Instant::now();
        let mut menu = Menu::new(vec![stack("minecraft:oak_log", 1), None]);
        let mut craft = tap(now);
        assert_eq!(menu.step(&mut craft, now), Step::Place);
        assert_eq!(menu.step(&mut craft, now), Step::Wait);
        menu.inventory[0] = None;
        menu.grid[0] = stack("minecraft:oak_log", 1);
        assert_eq!(menu.step(&mut craft, now), Step::Wait);
        menu.result = stack("minecraft:oak_planks", 4);
        assert_eq!(menu.step(&mut craft, now), Step::MoveResult);
        assert_eq!(menu.step(&mut craft, now), Step::Wait);
        menu.grid[0] = None;
        menu.result = None;
        assert_eq!(menu.step(&mut craft, now), Step::Wait);
        menu.inventory[0] = stack("minecraft:oak_planks", 4);
        assert_eq!(menu.step(&mut craft, now), Step::Stop);
    }

    #[test]
    fn no_answer_ends_the_craft_without_asking_again() {
        let now = Instant::now();
        let menu = Menu::new(vec![stack("minecraft:oak_log", 1)]);
        let mut craft = held(now, now);
        assert_eq!(menu.step(&mut craft, now), Step::Place);
        assert_eq!(menu.step(&mut craft, now + ANSWER_WAIT / 2), Step::Wait);
        assert_eq!(menu.step(&mut craft, now + ANSWER_WAIT), Step::Stop);
    }

    #[test]
    fn a_craft_that_times_out_with_a_full_grid_sends_nothing_and_the_next_press_clears_it() {
        let now = Instant::now();
        let mut menu = Menu::new(vec![None; 2]);
        let mut craft = held(now, now);
        assert_eq!(menu.step(&mut craft, now), Step::Place);
        menu.grid[0] = stack("minecraft:oak_log", 1);
        assert_eq!(menu.step(&mut craft, now + ANSWER_WAIT), Step::Stop);
        let later = now + ANSWER_WAIT;
        let mut next = tap(later);
        assert_eq!(menu.step(&mut next, later), Step::Return(0));
        menu.grid[0] = None;
        menu.inventory[0] = stack("minecraft:oak_log", 1);
        assert_eq!(menu.step(&mut next, later), Step::Place);
    }

    #[test]
    fn a_result_that_is_not_the_recipes_stops_the_craft_with_nothing_moved() {
        let now = Instant::now();
        for other in [
            stack("minecraft:diamond", 1).unwrap(),
            stack("minecraft:oak_planks", 2).unwrap(),
        ] {
            let mut menu = Menu::new(vec![None; 2]);
            let mut craft = held(now, now);
            assert_eq!(menu.step(&mut craft, now), Step::Place);
            menu.grid[0] = stack("minecraft:oak_log", 1);
            menu.result = Some(other);
            assert_eq!(menu.step(&mut craft, now), Step::Stop);
        }
    }

    #[test]
    fn a_stop_with_the_placement_in_flight_still_moves_nothing_unexpected() {
        let now = Instant::now();
        let mut menu = Menu::new(vec![None; 2]);
        let mut craft = held(now, now);
        assert_eq!(menu.step(&mut craft, now), Step::Place);
        craft.stop();
        menu.grid[0] = stack("minecraft:oak_log", 1);
        menu.result = stack("minecraft:diamond", 1);
        assert_eq!(menu.step(&mut craft, now), Step::Stop);
    }

    #[test]
    fn any_of_a_recipes_results_is_its_own() {
        let now = Instant::now();
        let mut menu = Menu::new(vec![None; 2]);
        menu.recipe_results = vec![
            stack("minecraft:tipped_arrow", 8).unwrap(),
            stack("minecraft:spectral_arrow", 8).unwrap(),
        ];
        let mut craft = tap(now);
        assert_eq!(menu.step(&mut craft, now), Step::Place);
        menu.result = stack("minecraft:spectral_arrow", 8);
        assert_eq!(menu.step(&mut craft, now), Step::MoveResult);
    }

    #[test]
    fn a_hold_goes_on_until_the_items_run_out() {
        let now = Instant::now();
        let mut menu = Menu::new(vec![None; 2]);
        let mut craft = held(now, now);
        for done in 1..=3 {
            assert_eq!(menu.step(&mut craft, now), Step::Place);
            menu.result = stack("minecraft:stick", 4);
            assert_eq!(menu.step(&mut craft, now), Step::MoveResult);
            menu.result = None;
            menu.inventory[0] = stack("minecraft:stick", 4 * done);
        }
        menu.craftable = false;
        assert_eq!(menu.step(&mut craft, now), Step::Stop);
    }

    #[test]
    fn a_result_without_room_for_all_of_it_never_moves() {
        let now = Instant::now();
        let mut menu = Menu::new(vec![
            stack("minecraft:oak_planks", 62),
            stack("minecraft:oak_log", 2),
        ]);
        let mut craft = held(now, now);
        assert_eq!(menu.step(&mut craft, now), Step::Place);
        menu.inventory[1] = stack("minecraft:oak_log", 1);
        menu.grid[0] = stack("minecraft:oak_log", 1);
        menu.result = stack("minecraft:oak_planks", 4);
        assert_eq!(menu.step(&mut craft, now), Step::Return(0));
        menu.grid[0] = None;
        menu.result = None;
        menu.inventory[1] = stack("minecraft:oak_log", 2);
        assert_eq!(menu.step(&mut craft, now), Step::Stop);
    }

    #[test]
    fn a_full_inventory_leaves_the_remainder_in_the_grid() {
        let now = Instant::now();
        let mut menu = Menu::new(vec![stack("minecraft:dirt", 64)]);
        let mut craft = held(now, now);
        menu.grid[2] = stack("minecraft:bucket", 1);
        assert_eq!(menu.step(&mut craft, now), Step::Stop);
    }

    #[test]
    fn a_remainder_goes_back_before_the_next_placement() {
        let now = Instant::now();
        let mut menu = Menu::new(vec![None, None]);
        let mut craft = held(now, now);
        assert_eq!(menu.step(&mut craft, now), Step::Place);
        menu.result = stack("minecraft:cake", 1);
        menu.grid[1] = stack("minecraft:milk_bucket", 1);
        assert_eq!(menu.step(&mut craft, now), Step::MoveResult);
        menu.result = None;
        menu.grid[1] = stack("minecraft:bucket", 1);
        menu.inventory[0] = stack("minecraft:cake", 1);
        assert_eq!(menu.step(&mut craft, now), Step::Return(1));
        assert_eq!(menu.step(&mut craft, now), Step::Wait);
        menu.grid[1] = None;
        menu.inventory[1] = stack("minecraft:bucket", 1);
        assert_eq!(menu.step(&mut craft, now), Step::Place);
    }

    #[test]
    fn what_the_player_left_in_the_grid_goes_back_rather_than_being_crafted() {
        let now = Instant::now();
        let mut menu = Menu::new(vec![None]);
        menu.grid[0] = stack("minecraft:oak_log", 1);
        menu.result = stack("minecraft:oak_planks", 4);
        let mut craft = tap(now);
        assert_eq!(menu.step(&mut craft, now), Step::Return(0));
        menu.grid[0] = None;
        menu.inventory[0] = stack("minecraft:oak_log", 1);
        assert_eq!(menu.step(&mut craft, now), Step::Wait);
        menu.result = None;
        assert_eq!(menu.step(&mut craft, now), Step::Place);
    }

    #[test]
    fn a_tap_makes_one_and_a_hold_waits_for_the_delay() {
        let now = Instant::now();
        let later = now + Duration::from_millis(350);
        let mut menu = Menu::new(vec![None; 2]);
        let mut craft = tap(now);
        make_one(&mut menu, &mut craft, 4, now);
        assert_eq!(menu.step(&mut craft, later), Step::Stop);
        let mut menu = Menu::new(vec![None; 2]);
        let mut craft = held(later, now);
        make_one(&mut menu, &mut craft, 4, now);
        assert_eq!(menu.step(&mut craft, now), Step::Wait);
        assert_eq!(menu.step(&mut craft, later), Step::Place);
    }

    #[test]
    fn letting_go_before_the_delay_ends_the_wait_at_once() {
        let now = Instant::now();
        let later = now + Duration::from_secs(60);
        let mut menu = Menu::new(vec![None; 2]);
        let mut craft = held(later, now);
        make_one(&mut menu, &mut craft, 4, now);
        assert_eq!(menu.step(&mut craft, now), Step::Wait);
        craft.let_go();
        assert_eq!(menu.step(&mut craft, now), Step::Stop);
    }

    #[test]
    fn letting_go_finishes_the_craft_in_flight_and_empties_the_grid() {
        let now = Instant::now();
        let mut menu = Menu::new(vec![None; 3]);
        let mut craft = held(now, now);
        make_one(&mut menu, &mut craft, 4, now);
        assert_eq!(menu.step(&mut craft, now), Step::Place);
        craft.let_go();
        assert_eq!(menu.step(&mut craft, now), Step::Wait);
        menu.result = stack("minecraft:cake", 1);
        menu.grid[1] = stack("minecraft:milk_bucket", 1);
        assert_eq!(menu.step(&mut craft, now), Step::MoveResult);
        menu.result = None;
        menu.grid[1] = stack("minecraft:bucket", 1);
        menu.inventory[1] = stack("minecraft:cake", 1);
        assert_eq!(menu.step(&mut craft, now), Step::Return(1));
        menu.grid[1] = None;
        menu.inventory[2] = stack("minecraft:bucket", 1);
        assert_eq!(menu.step(&mut craft, now), Step::Stop);
    }

    #[test]
    fn stopping_before_anything_went_out_sends_nothing() {
        let now = Instant::now();
        let menu = Menu::new(vec![None]);
        let mut craft = tap(now);
        craft.stop();
        assert_eq!(menu.step(&mut craft, now), Step::Stop);
    }

    #[test]
    fn stopping_keeps_only_the_craft_in_flight() {
        let now = Instant::now();
        let mut menu = Menu::new(vec![None; 2]);
        let mut craft = held(now, now);
        make_one(&mut menu, &mut craft, 4, now);
        assert_eq!(menu.step(&mut craft, now), Step::Place);
        craft.stop();
        menu.result = stack("minecraft:stick", 4);
        assert_eq!(menu.step(&mut craft, now), Step::MoveResult);
        craft.stop();
        menu.result = None;
        menu.inventory[0] = stack("minecraft:stick", 8);
        assert_eq!(menu.step(&mut craft, now), Step::Stop);
    }

    #[test]
    fn a_refused_placement_ends_it_with_the_grid_returned() {
        let now = Instant::now();
        let mut menu = Menu::new(vec![None; 2]);
        let mut craft = held(now, now);
        assert_eq!(menu.step(&mut craft, now), Step::Place);
        craft.refused();
        menu.grid[0] = stack("minecraft:oak_log", 1);
        assert_eq!(menu.step(&mut craft, now), Step::Return(0));
        menu.grid[0] = None;
        menu.inventory[0] = stack("minecraft:oak_log", 1);
        assert_eq!(menu.step(&mut craft, now), Step::Stop);
    }
}
