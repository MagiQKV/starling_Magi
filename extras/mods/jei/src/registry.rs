//! JEI central registry: ingredients, categories, recipes, catalysts, lookup index, and plugins.

use crate::api::ingredient::text_plain_fallback;
use crate::api::{
    AliasRegistration, CatalystRegistration, CategoryRegistration, ClickableArea,
    ExtraIngredientRegistration, Focus, FocusGroup, GuiContainerHandler, GuiHandlerRegistration,
    IngredientRegistration, IngredientTypeHandler, IngredientTypeId, JeiPlugin, RecipeCategory,
    RecipeIngredientRole, RecipeLayoutBuilder, RecipeRegistration, RecipeTransferHandler,
    RecipeTypeId, RegisteredRecipe, SubtypeManager, SubtypeRegistration, TransferRegistration,
    TypedIngredient, UidContext,
};
use crate::search::{SearchEntry, SearchQuery};
use mod_api::{ClientHost, Host};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Indexed recipe entry with pre-built layout slots for fast lookup and rendering.
#[derive(Clone)]
pub struct IndexedRecipe {
    pub recipe_type: RecipeTypeId,
    pub recipe: RegisteredRecipe,
    pub layout: RecipeLayoutBuilder,
    pub input_uids: HashSet<String>,
    pub output_uids: HashSet<String>,
}

/// Live JEI registry rebuilt whenever a world loads or recipes/resources reload.
#[derive(Default)]
pub struct JeiRegistry {
    /// Custom ingredient type handlers.
    pub ingredient_handlers: HashMap<IngredientTypeId, Arc<dyn IngredientTypeHandler>>,
    /// Subtype manager for deduplication and recipe lookup matching.
    pub subtypes: SubtypeManager,
    /// Ordered list of all visible ingredients paired with their pre-indexed search entries.
    pub ingredients: Vec<(TypedIngredient, SearchEntry)>,
    /// Ordered list of registered recipe categories.
    pub categories: Vec<Arc<dyn RecipeCategory>>,
    /// Lookup from `RecipeTypeId` to index in `categories`.
    pub category_index: HashMap<RecipeTypeId, usize>,
    /// Indexed recipes grouped by `RecipeTypeId`.
    pub recipes_by_type: HashMap<RecipeTypeId, Vec<IndexedRecipe>>,
    /// Catalysts grouped by `RecipeTypeId`.
    pub catalysts_by_type: HashMap<RecipeTypeId, Vec<TypedIngredient>>,
    /// Registered recipe transfer handlers.
    pub transfer_handlers: Vec<Arc<dyn RecipeTransferHandler>>,
    /// Registered GUI container handlers keyed by menu/screen ID.
    pub gui_handlers: HashMap<String, Vec<Arc<dyn GuiContainerHandler>>>,
    /// Static clickable areas keyed by menu/screen ID.
    pub clickable_areas: HashMap<String, Vec<ClickableArea>>,
    /// Search aliases keyed by ingredient UID.
    pub aliases: HashMap<String, Vec<String>>,
}

/// JEI `PluginCaller` (`mezz.jei.library.load.PluginCaller`): isolates every plugin callback
/// so a panicking plugin is logged and skipped without breaking JEI or other plugins.
pub fn call_plugin<F, R>(plugin_uid: &str, phase: &str, f: F) -> Option<R>
where
    F: FnOnce() -> R,
{
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(val) => Some(val),
        Err(_) => {
            log::warn!(
                "jei: PluginCaller: plugin '{plugin_uid}' panicked during {phase}; skipping"
            );
            None
        }
    }
}

impl JeiRegistry {
    /// Resolve the canonical UID for `ing`, delegating custom ingredients to their registered
    /// [`IngredientTypeHandler::unique_id`] when present.
    pub fn ingredient_uid(
        &self,
        host: &dyn Host,
        ing: &TypedIngredient,
        context: UidContext,
    ) -> String {
        if let TypedIngredient::Custom(custom) = ing
            && let Some(handler) = self.ingredient_handlers.get(&custom.type_id)
            && let Some(uid) = call_plugin(&custom.type_id.0, "unique_id", || {
                handler.unique_id(custom, context)
            })
        {
            return format!("{}:{uid}", custom.type_id.0);
        }
        self.subtypes.uid(host, ing, context)
    }

    /// Build a fresh registry by running all `plugins` in registration order through
    /// JEI's `PluginCaller` isolation boundary.
    pub fn build(
        host: &dyn ClientHost,
        base_ingredients: Vec<(TypedIngredient, SearchEntry)>,
        plugins: &[Arc<dyn JeiPlugin>],
    ) -> Self {
        let mut reg = Self::default();

        // 1. Subtypes
        for plugin in plugins {
            let uid = plugin.plugin_uid().to_owned();
            let mut sub_reg = SubtypeRegistration {
                manager: &mut reg.subtypes,
            };
            call_plugin(&uid, "register_item_subtypes", || {
                plugin.register_item_subtypes(&mut sub_reg);
            });
            call_plugin(&uid, "register_fluid_subtypes", || {
                plugin.register_fluid_subtypes(&mut sub_reg);
            });
        }

        // 2. Custom ingredient types & extra ingredients & aliases
        let mut ing_reg = IngredientRegistration::default();
        let mut extra_reg = ExtraIngredientRegistration::default();
        let mut alias_reg = AliasRegistration::default();
        for plugin in plugins {
            let uid = plugin.plugin_uid().to_owned();
            call_plugin(&uid, "register_ingredients", || {
                plugin.register_ingredients(&mut ing_reg);
            });
            call_plugin(&uid, "register_extra_ingredients", || {
                plugin.register_extra_ingredients(&mut extra_reg);
            });
            call_plugin(&uid, "register_ingredient_aliases", || {
                plugin.register_ingredient_aliases(&mut alias_reg);
            });
        }
        reg.ingredient_handlers = ing_reg.handlers;
        for (ing, alias_list) in alias_reg.aliases {
            let uid = reg.ingredient_uid(host, &ing, UidContext::Ingredient);
            reg.aliases
                .entry(uid)
                .or_default()
                .extend(alias_list.into_iter().map(|a| a.to_lowercase()));
        }

        // Deduplicate ingredients preserving order.
        let mut seen = HashSet::new();
        for (ing, mut entry) in base_ingredients {
            let uid = reg.ingredient_uid(host, &ing, UidContext::Ingredient);
            if seen.insert(uid.clone()) {
                if let Some(extra_aliases) = reg.aliases.get(&uid) {
                    entry.aliases.extend(extra_aliases.iter().cloned());
                }
                reg.ingredients.push((ing, entry));
            }
        }
        for ing in ing_reg.ingredients.into_iter().chain(extra_reg.extras) {
            let uid = reg.ingredient_uid(host, &ing, UidContext::Ingredient);
            if seen.insert(uid.clone()) {
                let res_id = ing.resource_id(host);
                let mod_id = ing.mod_id(host);
                let mut entry = SearchEntry {
                    display_name: res_id.to_lowercase(),
                    mod_id: mod_id.to_lowercase(),
                    mod_name: mod_id.to_lowercase(),
                    resource_id: res_id.to_lowercase(),
                    ..SearchEntry::default()
                };
                if let TypedIngredient::Custom(ref c) = ing {
                    entry.display_name = text_plain_fallback(&c.display_name).to_lowercase();
                }
                if let Some(extra_aliases) = reg.aliases.get(&uid) {
                    entry.aliases.extend(extra_aliases.iter().cloned());
                }
                reg.ingredients.push((ing, entry));
            }
        }

        // 3. Categories
        let mut cat_reg = CategoryRegistration::default();
        for plugin in plugins {
            let uid = plugin.plugin_uid().to_owned();
            call_plugin(&uid, "register_categories", || {
                plugin.register_categories(&mut cat_reg);
            });
        }
        for cat in cat_reg.categories {
            let id = cat.recipe_type();
            if !reg.category_index.contains_key(&id) {
                let idx = reg.categories.len();
                reg.category_index.insert(id, idx);
                reg.categories.push(cat);
            }
        }

        // 4. Catalysts
        let mut cat_catalyst_reg = CatalystRegistration::default();
        for plugin in plugins {
            let uid = plugin.plugin_uid().to_owned();
            call_plugin(&uid, "register_recipe_catalysts", || {
                plugin.register_recipe_catalysts(&mut cat_catalyst_reg);
            });
        }
        reg.catalysts_by_type = cat_catalyst_reg.catalysts;

        // 5. Recipes
        let mut recipe_reg = RecipeRegistration::default();
        for plugin in plugins {
            let uid = plugin.plugin_uid().to_owned();
            call_plugin(&uid, "register_recipes", || {
                plugin.register_recipes(host, &mut recipe_reg);
            });
        }
        let empty_focus = FocusGroup::empty();
        for (recipe_type, recipes) in recipe_reg.recipes {
            let Some(&cat_idx) = reg.category_index.get(&recipe_type) else {
                continue;
            };
            let category = &reg.categories[cat_idx];
            let mut indexed = Vec::with_capacity(recipes.len());
            for recipe in recipes {
                let mut layout = RecipeLayoutBuilder::default();
                let ok = call_plugin(&recipe_type.0, "set_recipe", || {
                    category.set_recipe(&mut layout, &recipe, &empty_focus);
                })
                .is_some();
                if !ok {
                    continue;
                }
                let input_uids = layout
                    .ingredients_for_role(RecipeIngredientRole::Input)
                    .into_iter()
                    .map(|i| reg.ingredient_uid(host, i, UidContext::Recipe))
                    .collect();
                let output_uids = layout
                    .ingredients_for_role(RecipeIngredientRole::Output)
                    .into_iter()
                    .map(|i| reg.ingredient_uid(host, i, UidContext::Recipe))
                    .collect();
                indexed.push(IndexedRecipe {
                    recipe_type: recipe_type.clone(),
                    recipe,
                    layout,
                    input_uids,
                    output_uids,
                });
            }
            reg.recipes_by_type
                .entry(recipe_type)
                .or_default()
                .extend(indexed);
        }

        // 6. Transfer handlers & GUI handlers
        let mut transfer_reg = TransferRegistration::default();
        let mut gui_reg = GuiHandlerRegistration::default();
        for plugin in plugins {
            let uid = plugin.plugin_uid().to_owned();
            call_plugin(&uid, "register_recipe_transfer_handlers", || {
                plugin.register_recipe_transfer_handlers(&mut transfer_reg);
            });
            call_plugin(&uid, "register_gui_handlers", || {
                plugin.register_gui_handlers(&mut gui_reg);
            });
        }
        reg.transfer_handlers = transfer_reg.handlers;
        reg.gui_handlers = gui_reg.container_handlers;
        reg.clickable_areas = gui_reg.clickable_areas;

        reg
    }

    /// Filter ingredients by `query`, returning indices into `self.ingredients`.
    pub fn filter_ingredients(&self, query: &SearchQuery) -> Vec<usize> {
        if query.is_empty() {
            return (0..self.ingredients.len()).collect();
        }
        self.ingredients
            .iter()
            .enumerate()
            .filter_map(|(idx, (_, entry))| query.matches(entry).then_some(idx))
            .collect()
    }

    /// Look up categories and matching recipes for `focus` (`R` = Output, `U` = Input/Catalyst).
    /// Returns `(category_index, Vec<recipe_index>)` pairs in category registration order.
    pub fn lookup(&self, host: &dyn Host, focus: Option<&Focus>) -> Vec<(usize, Vec<usize>)> {
        let mut out = Vec::new();
        for (cat_idx, category) in self.categories.iter().enumerate() {
            let rtype = category.recipe_type();
            let Some(recipes) = self.recipes_by_type.get(&rtype) else {
                continue;
            };
            if recipes.is_empty() {
                continue;
            }
            let Some(focus) = focus else {
                out.push((cat_idx, (0..recipes.len()).collect()));
                continue;
            };
            let target_uid = self.ingredient_uid(host, &focus.ingredient, UidContext::Recipe);
            match focus.role {
                RecipeIngredientRole::Output => {
                    let matching: Vec<usize> = recipes
                        .iter()
                        .enumerate()
                        .filter_map(|(i, r)| r.output_uids.contains(&target_uid).then_some(i))
                        .collect();
                    if !matching.is_empty() {
                        out.push((cat_idx, matching));
                    }
                }
                RecipeIngredientRole::Input => {
                    let is_catalyst = self.catalysts_by_type.get(&rtype).is_some_and(|cats| {
                        cats.iter()
                            .any(|c| self.ingredient_uid(host, c, UidContext::Recipe) == target_uid)
                    });
                    if is_catalyst {
                        out.push((cat_idx, (0..recipes.len()).collect()));
                    } else {
                        let matching: Vec<usize> = recipes
                            .iter()
                            .enumerate()
                            .filter_map(|(i, r)| r.input_uids.contains(&target_uid).then_some(i))
                            .collect();
                        if !matching.is_empty() {
                            out.push((cat_idx, matching));
                        }
                    }
                }
                RecipeIngredientRole::Catalyst => {
                    let is_catalyst = self.catalysts_by_type.get(&rtype).is_some_and(|cats| {
                        cats.iter()
                            .any(|c| self.ingredient_uid(host, c, UidContext::Recipe) == target_uid)
                    });
                    if is_catalyst {
                        out.push((cat_idx, (0..recipes.len()).collect()));
                    }
                }
                RecipeIngredientRole::RenderOnly => {}
            }
        }
        out
    }

    /// Look up all recipes for a specific list of `recipe_types` (used by clickable areas).
    pub fn lookup_categories(&self, recipe_types: &[RecipeTypeId]) -> Vec<(usize, Vec<usize>)> {
        let mut out = Vec::new();
        for rtype in recipe_types {
            if let Some(&cat_idx) = self.category_index.get(rtype)
                && let Some(recipes) = self.recipes_by_type.get(rtype)
                && !recipes.is_empty()
            {
                out.push((cat_idx, (0..recipes.len()).collect()));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{CategoryIcon, CustomIngredient, RecipeCategory};
    use mod_api::Text;

    fn test_ing(id: &str) -> TypedIngredient {
        TypedIngredient::Custom(CustomIngredient {
            type_id: IngredientTypeId::new("test:item"),
            id: id.to_owned(),
            display_name: Text::literal(id),
            mod_id: "testmod".to_owned(),
            data: None,
        })
    }

    struct TestCrushingRecipe {
        input: TypedIngredient,
        output: TypedIngredient,
    }

    struct TestCrushingCategory;
    impl RecipeCategory for TestCrushingCategory {
        fn recipe_type(&self) -> RecipeTypeId {
            RecipeTypeId::new("testmod:crushing")
        }
        fn title(&self) -> Text {
            Text::translate("testmod.jei.crushing", vec![])
        }
        fn width(&self) -> i32 {
            116
        }
        fn height(&self) -> i32 {
            54
        }
        fn icon(&self) -> Option<CategoryIcon> {
            Some(CategoryIcon::Ingredient(test_ing("minecraft:cobblestone")))
        }
        fn set_recipe(
            &self,
            builder: &mut RecipeLayoutBuilder,
            recipe: &RegisteredRecipe,
            _focuses: &FocusGroup,
        ) {
            if let Some(r) = recipe.downcast_ref::<TestCrushingRecipe>() {
                builder
                    .add_input_slot(10, 18)
                    .add_ingredient(r.input.clone());
                builder
                    .add_output_slot(80, 18)
                    .add_ingredient(r.output.clone());
            }
        }
    }

    struct TestPlugin;
    impl JeiPlugin for TestPlugin {
        fn plugin_uid(&self) -> String {
            "testmod:jei_plugin".to_owned()
        }
        fn register_categories(&self, registration: &mut CategoryRegistration) {
            registration.add_category(Arc::new(TestCrushingCategory));
        }
        fn register_recipe_catalysts(&self, registration: &mut CatalystRegistration) {
            registration.add_catalyst(
                RecipeTypeId::new("testmod:crushing"),
                test_ing("minecraft:piston"),
            );
        }
        fn register_recipes(&self, _host: &dyn ClientHost, registration: &mut RecipeRegistration) {
            registration.add_recipe_with_id(
                RecipeTypeId::new("testmod:crushing"),
                "testmod:cobble_to_gravel",
                TestCrushingRecipe {
                    input: test_ing("minecraft:cobblestone"),
                    output: test_ing("minecraft:gravel"),
                },
            );
        }
    }

    struct DummyClientHost;
    impl mod_api::Host for DummyClientHost {}
    mod_api::impl_host_areas!(DummyClientHost);
    impl mod_api::ClientHost for DummyClientHost {}
    mod_api::impl_client_host_areas!(DummyClientHost);

    #[test]
    fn plugin_category_catalyst_and_lookup_work() {
        let host = DummyClientHost;
        let plugins: Vec<Arc<dyn JeiPlugin>> = vec![Arc::new(TestPlugin)];
        let reg = JeiRegistry::build(&host, Vec::new(), &plugins);
        assert_eq!(reg.categories.len(), 1);

        // Recipe lookup (R on gravel)
        let by_output = reg.lookup(&host, Some(&Focus::output(test_ing("minecraft:gravel"))));
        assert_eq!(by_output, vec![(0, vec![0])]);

        // Usage lookup (U on cobblestone)
        let by_input = reg.lookup(
            &host,
            Some(&Focus::input(test_ing("minecraft:cobblestone"))),
        );
        assert_eq!(by_input, vec![(0, vec![0])]);

        // Catalyst usage lookup (U on piston)
        let by_catalyst = reg.lookup(&host, Some(&Focus::input(test_ing("minecraft:piston"))));
        assert_eq!(by_catalyst, vec![(0, vec![0])]);

        // Unrelated item returns empty
        let unrelated = reg.lookup(&host, Some(&Focus::output(test_ing("minecraft:diamond"))));
        assert!(unrelated.is_empty());
    }

    struct PanickingPlugin;
    impl JeiPlugin for PanickingPlugin {
        fn plugin_uid(&self) -> String {
            "badmod:panicking_plugin".to_owned()
        }
        fn register_categories(&self, _registration: &mut CategoryRegistration) {
            panic!("simulated plugin crash in register_categories");
        }
        fn register_recipes(&self, _host: &dyn ClientHost, _registration: &mut RecipeRegistration) {
            panic!("simulated plugin crash in register_recipes");
        }
    }

    #[test]
    fn panicking_plugin_is_isolated_and_other_plugins_still_load() {
        let host = DummyClientHost;
        let plugins: Vec<Arc<dyn JeiPlugin>> =
            vec![Arc::new(PanickingPlugin), Arc::new(TestPlugin)];
        let reg = JeiRegistry::build(&host, Vec::new(), &plugins);
        assert_eq!(reg.categories.len(), 1);
        let by_output = reg.lookup(&host, Some(&Focus::output(test_ing("minecraft:gravel"))));
        assert_eq!(by_output, vec![(0, vec![0])]);
    }
}
