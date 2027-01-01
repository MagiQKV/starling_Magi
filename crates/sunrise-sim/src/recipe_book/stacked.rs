//! `StackedContents` and `StackedItemContents`: the item counts a recipe book asks
//! (`canCraft`, `getBiggestCraftableStack`) and a server's placement fills.
use crate::crafting::Ingredient;
use crate::fast_hash::FxHashMap;
use crate::items::ItemStack;
use std::sync::Arc;

use super::picker::{Picker, PickerScratch};
use std::cell::RefCell;

thread_local! {
    static PICKER_SCRATCH: RefCell<PickerScratch> = RefCell::new(PickerScratch::default());
}

fn with_picker_scratch<R>(f: impl FnOnce(PickerScratch) -> (R, PickerScratch)) -> R {
    let scratch = PICKER_SCRATCH
        .try_with(|cell| {
            cell.try_borrow_mut()
                .ok()
                .map(|mut s| std::mem::take(&mut *s))
        })
        .ok()
        .flatten()
        .unwrap_or_default();
    let (result, scratch) = f(scratch);
    let _ = PICKER_SCRATCH.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

/// `StackedContents<Holder<Item>>`: item counts in an iteration order.
#[derive(Clone, Debug, Default)]
pub struct Stacked {
    keys: Vec<Arc<str>>,
    amounts: Vec<i32>,
    index: FxHashMap<Arc<str>, usize>, // LOOKUP
}

/// `Inventory.isUsableForCrafting`: not damaged, enchanted or renamed.
pub fn usable_for_crafting(stack: &ItemStack) -> bool {
    stack.damage == 0 && stack.enchantments().is_empty() && stack.custom_name().is_none()
}

impl Stacked {
    /// `StackedContents.account`.
    pub fn account(&mut self, item: &Arc<str>, count: i32) {
        match self.index.get(item) {
            Some(&i) => self.amounts[i] += count,
            None => {
                self.index.insert(item.clone(), self.keys.len());
                self.keys.push(item.clone());
                self.amounts.push(count);
            }
        }
    }
    /// `StackedItemContents.accountStack(stack, maxCount)`.
    pub fn account_stack(&mut self, stack: &ItemStack, max: u32) {
        if stack.count > 0 {
            self.account(&stack.item, stack.count.min(max) as i32);
        }
    }
    /// `accountSimpleStack`.
    pub fn account_simple(&mut self, stack: &ItemStack, max: u32) {
        if usable_for_crafting(stack) {
            self.account_stack(stack, max);
        }
    }
    /// Reorders the keys: the given items first, in that order (vanilla's hash
    /// map order for the same items), then the rest as they were.
    pub fn set_order(&mut self, order: &[String]) {
        let mut keys: Vec<Arc<str>> = order
            .iter()
            .filter_map(|o| self.index.get_key_value(o.as_str()).map(|(k, _)| k.clone()))
            .collect();
        for k in &self.keys {
            if !keys.contains(k) {
                keys.push(k.clone());
            }
        }
        let amounts = keys.iter().map(|k| self.amounts[self.index[k]]).collect();
        self.index = keys
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, k)| (k, i))
            .collect();
        self.keys = keys;
        self.amounts = amounts;
    }
    pub fn keys(&self) -> &[Arc<str>] {
        &self.keys
    }
    /// `canCraft(ingredients, null)` without touching the counts (the recipe
    /// book's craftable test; the answer does not depend on the order; no
    /// ingredients at all can always be found).
    pub fn can_craft(&self, ingredients: &[&Ingredient]) -> bool {
        self.can_craft_list(ingredients)
    }

    /// Owned-slice form of [`Self::can_craft`] to avoid collecting `&Ingredient` refs per recipe.
    pub fn can_craft_owned(&self, ingredients: &[Ingredient]) -> bool {
        self.can_craft_list(ingredients)
    }

    fn can_craft_list<L: IngredientList + ?Sized>(&self, ingredients: &L) -> bool {
        if let Some(result) = self.fast_can_craft(ingredients) {
            return result;
        }

        // Only the compact amounts vector needs copying for an overlapping recipe.
        let mut amounts = self.amounts.clone();
        with_picker_scratch(|scratch| {
            let mut picker = Picker::with_scratch(
                &mut amounts,
                ingredients.len(),
                |key, ingredient| {
                    i32::from(ingredients.get(ingredient).items.contains(&*self.keys[key]))
                        * i32::MAX
                },
                scratch,
            );
            let result = picker.try_pick(1, None);
            (result, picker.into_scratch())
        })
    }

    fn fast_can_craft<L: IngredientList + ?Sized>(&self, ingredients: &L) -> Option<bool> {
        if ingredients.is_empty() {
            return Some(true);
        }

        let available = self
            .amounts
            .iter()
            .filter(|&&amount| amount > 0)
            .fold(0u64, |acc, &amount| acc.saturating_add(amount as u64));
        if available < u64::try_from(ingredients.len()).unwrap_or(u64::MAX) {
            return Some(false);
        }

        let mut disjoint = true;
        for i in 0..ingredients.len() {
            let ingredient = ingredients.get(i);
            let has_match = ingredient.items.iter().any(|item| {
                self.index
                    .get(item.as_str())
                    .is_some_and(|index| self.amounts[*index] > 0)
            });
            if !has_match {
                return Some(false);
            }
            if disjoint {
                for previous in 0..i {
                    if ingredient
                        .items
                        .iter()
                        .any(|item| ingredients.get(previous).items.contains(item))
                    {
                        disjoint = false;
                        break;
                    }
                }
            }
        }
        disjoint.then_some(true)
    }
    fn pick(
        &mut self,
        ingredients: &[&Ingredient],
        amount: i32,
        all: bool,
        output: Option<&mut Vec<Arc<str>>>,
    ) -> i32 {
        let keys = &self.keys;
        let mut selected = Vec::new();
        let result = with_picker_scratch(|scratch| {
            let mut picker = Picker::with_scratch(
                &mut self.amounts,
                ingredients.len(),
                |key, ingredient| {
                    if ingredients[ingredient].items.contains(&*keys[key]) {
                        i32::MAX
                    } else {
                        0
                    }
                },
                scratch,
            );
            let target = output.as_ref().map(|_| &mut selected);
            let result = if all {
                picker.try_pick_all(amount, target)
            } else {
                i32::from(picker.try_pick(amount, target))
            };
            (result, picker.into_scratch())
        });
        if let Some(output) = output {
            output.extend(selected.into_iter().map(|index| keys[index].clone()));
        }
        result
    }
    /// `tryPick` (`canCraft(recipe, amount, output)`).
    /// When `output` is `None` this is a non-destructive check: `self` is not
    /// mutated. When `output` is `Some`, the matched items are deducted from
    /// `self` and recorded in `output`.
    pub fn try_pick(
        &mut self,
        ingredients: &[&Ingredient],
        amount: i32,
        output: Option<&mut Vec<Arc<str>>>,
    ) -> bool {
        self.pick(ingredients, amount, false, output) != 0
    }
    /// `tryPickAll` (`getBiggestCraftableStack`).
    pub fn try_pick_all(
        &mut self,
        ingredients: &[&Ingredient],
        max_size: i32,
        output: Option<&mut Vec<Arc<str>>>,
    ) -> i32 {
        self.pick(ingredients, max_size, true, output)
    }
}

trait IngredientList {
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn get(&self, index: usize) -> &Ingredient;
}

impl IngredientList for [&Ingredient] {
    fn len(&self) -> usize {
        <[&Ingredient]>::len(self)
    }

    fn get(&self, index: usize) -> &Ingredient {
        self[index]
    }
}

impl IngredientList for [Ingredient] {
    fn len(&self) -> usize {
        <[Ingredient]>::len(self)
    }

    fn get(&self, index: usize) -> &Ingredient {
        &self[index]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ingredient(items: &[&str]) -> Ingredient {
        Ingredient::of(items.iter().map(|item| (*item).to_owned()).collect())
    }

    fn stock(items: &[(&str, i32)]) -> Stacked {
        let mut stacked = Stacked::default();
        for (item, count) in items {
            stacked.account(&Arc::from(*item), *count);
        }
        stacked
    }

    fn legacy_can_craft(stacked: &Stacked, ingredients: &[&Ingredient]) -> bool {
        stacked.clone().try_pick(ingredients, 1, None)
    }

    fn legacy_pick(stacked: &mut Stacked, ingredients: &[&Ingredient]) -> (bool, Vec<Arc<str>>) {
        let keys = &stacked.keys;
        let mut picker = Picker::new(
            &mut stacked.amounts,
            ingredients.len(),
            |key, ingredient| {
                i32::from(ingredients[ingredient].items.contains(&*keys[key])) * i32::MAX
            },
        );
        let mut selected = Vec::new();
        let crafted = picker.try_pick(1, Some(&mut selected));
        (
            crafted,
            selected
                .into_iter()
                .map(|index| keys[index].clone())
                .collect(),
        )
    }

    #[test]
    fn fast_craftability_matches_the_picker_at_boundaries_and_overlaps() {
        let any = ingredient(&["stick", "bone"]);
        let stick = ingredient(&["stick"]);
        let bone = ingredient(&["bone"]);
        let missing = ingredient(&["diamond"]);
        let cases = [
            vec![&any, &stick],
            vec![&stick, &stick],
            vec![&stick, &bone],
            vec![&missing],
            Vec::new(),
        ];
        for (items, expected) in [
            (
                &[("stick", 1), ("bone", 1)][..],
                [true, false, true, false, true],
            ),
            (
                &[("stick", 2), ("bone", 1)][..],
                [true, true, true, false, true],
            ),
        ] {
            let stacked = stock(items);
            for (ingredients, expected) in cases.iter().zip(expected) {
                assert_eq!(stacked.can_craft(ingredients), expected);
                assert_eq!(
                    stacked.can_craft(ingredients),
                    legacy_can_craft(&stacked, ingredients)
                );
            }
        }

        let mut optimized = stock(&[("stick", 1), ("bone", 1)]);
        let mut baseline = optimized.clone();
        let ingredients = [&any, &stick];
        let mut optimized_used = Vec::new();
        let optimized_result = optimized.try_pick(&ingredients, 1, Some(&mut optimized_used));
        let (baseline_result, baseline_used) = legacy_pick(&mut baseline, &ingredients);
        assert_eq!(
            (optimized_result, optimized_used),
            (baseline_result, baseline_used)
        );
    }

    #[test]
    fn large_recipe_sets_reuse_the_same_craftability_contract() {
        let names: Vec<String> = (0..1024).map(|index| format!("item{index}")).collect();
        let ingredients: Vec<Ingredient> = names
            .iter()
            .map(|name| ingredient(&[name.as_str()]))
            .collect();
        let refs: Vec<&Ingredient> = ingredients.iter().collect();
        let mut stacked = Stacked::default();
        for name in names.iter().step_by(2) {
            stacked.account(&Arc::from(name.as_str()), 1);
        }
        for (index, ingredient) in refs.iter().enumerate() {
            let one = [*ingredient];
            assert_eq!(
                stacked.can_craft(&one),
                legacy_can_craft(&stacked, &one),
                "recipe {index}"
            );
        }
    }

    #[test]
    fn stacked_stays_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Stacked>();
    }

    #[test]
    fn large_stock_counts_do_not_overflow_fast_craftability() {
        let stick = ingredient(&["stick"]);
        let stone = ingredient(&["stone"]);
        let stacked = stock(&[("stick", 1), ("stone", i32::MAX)]);
        let ingredients = [&stick, &stone];
        assert!(stacked.can_craft(&ingredients));
        assert_eq!(
            stacked.can_craft(&ingredients),
            legacy_can_craft(&stacked, &ingredients)
        );
    }

    #[test]
    fn scratch_reuse_matches_picker_across_overlapping_shapes() {
        let wide_a = ingredient(&["a", "b", "c"]);
        let wide_b = ingredient(&["b", "c", "d"]);
        let wide_c = ingredient(&["c", "d", "e"]);
        let wide_d = ingredient(&["a", "e"]);
        let narrow = ingredient(&["a", "b"]);
        let single = ingredient(&["a"]);
        let shapes: [&[&Ingredient]; 4] = [
            &[&wide_a, &wide_b, &wide_c, &wide_d],
            &[&narrow, &single],
            &[&wide_a, &wide_b, &narrow],
            &[&single, &single],
        ];
        let base = stock(&[("a", 1), ("b", 1), ("c", 1), ("d", 1)]);
        for shape in shapes {
            assert_eq!(base.can_craft(shape), legacy_can_craft(&base, shape));
            let mut opt = base.clone();
            let mut leg = base.clone();
            let mut opt_used = Vec::new();
            let opt_ok = opt.try_pick(shape, 1, Some(&mut opt_used));
            let (leg_ok, leg_used) = legacy_pick(&mut leg, shape);
            assert_eq!((opt_ok, opt_used), (leg_ok, leg_used));
        }
    }
}
