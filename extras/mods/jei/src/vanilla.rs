//! Built-in JEI Vanilla plugin: vanilla recipe categories, catalysts, clickable areas,
//! recipe transfer handlers, and ingredient list indexing from Sunrise's typed mod API.

use crate::api::ingredient::text_plain_fallback;
use crate::api::{
    CatalystRegistration, CategoryIcon, CategoryRegistration, FocusGroup, GuiHandlerRegistration,
    JeiPlugin, RecipeCategory, RecipeLayoutBuilder, RecipeRegistration, RecipeSlot,
    RecipeTransferError, RecipeTransferHandler, RecipeTypeId, Rect2i, RegisteredRecipe,
    TransferRegistration, TypedIngredient, recipe_types,
};
use crate::search::SearchEntry;
use mod_api::{
    ClientHost, CreativeTabPermissions, DrawContext, Host, Identifier, Ingredient, ItemStack,
    Recipe, RecipeRule, Text,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Data payload for a crafting/cooking/fuel/composting/brewing/information recipe in JEI's vanilla categories.
#[derive(Clone, Debug)]
pub struct SimpleRecipeData {
    pub id: Option<String>,
    pub inputs: Vec<Vec<ItemStack>>,
    pub outputs: Vec<ItemStack>,
    pub shapeless: bool,
    pub width: usize,
    pub height: usize,
    pub experience: Option<f32>,
    pub cooking_time: Option<u32>,
    pub note: Option<Text>,
}

fn item_stack_by_id(host: &dyn Host, id: &str, count: u32) -> Option<ItemStack> {
    let parsed = Identifier::parse(id).ok()?;
    let key = host.item_key(&parsed)?;
    ItemStack::new(key, count.max(1))
}

/// Collect the initial ingredient list from Sunrise's live creative tabs and item registry,
/// pre-indexed for JEI's search bar.
pub fn collect_base_ingredients(host: &mut dyn ClientHost) -> Vec<(TypedIngredient, SearchEntry)> {
    let mut stacks: Vec<(String, ItemStack)> = Vec::new();
    let mut seen_items: HashSet<String> = HashSet::new();

    // 1. Creative search tab items (preserves vanilla creative order & subtypes like potions/books).
    for mut stack in host.creative_search_items() {
        let Some(id) = stack.item().id(host).map(str::to_owned) else {
            continue;
        };
        if id == "minecraft:air" {
            continue;
        }
        let _ = stack.set_count(1);
        seen_items.insert(id.clone());
        stacks.push((id, stack));
    }

    // 2. Supplement: any registered item not present in creative tabs.
    for key in host.item_keys() {
        if let Some(id) = key.id(host).map(str::to_owned)
            && id != "minecraft:air"
            && seen_items.insert(id.clone())
        {
            stacks.push((id, ItemStack::of(key)));
        }
    }

    // Build creative tab membership map for `%tab` search.
    let mut item_tabs: HashMap<String, Vec<String>> = HashMap::new();
    if let Ok(tabs) = host.creative_tabs(CreativeTabPermissions::Normal) {
        for tab in &tabs.tabs {
            let tab_name = text_plain_fallback(&tab.display_name).to_lowercase();
            for entry in &tab.display_items {
                if let Some(id) = entry.item().id(host) {
                    item_tabs
                        .entry(id.to_owned())
                        .or_default()
                        .push(tab_name.clone());
                }
            }
        }
    }

    let loaded_mods = host.mods();
    // JEI `ColorGetter` (`mezz.jei.library.color.ColorGetter`): sample RGBA pixels from the
    // already-stitched block atlas via `block_sprites` + `render_assets().atlas_sprite_pixels`
    // (zero PNG disk I/O at startup).
    let mut block_indices: Vec<usize> = Vec::new();
    let mut block_states: Vec<mod_api::BlockState> = Vec::new();
    for (idx, (resource_id, _)) in stacks.iter().enumerate() {
        if let Some(bkey) = host.block_key(resource_id)
            && let Some(state) = host.block_state_default(bkey)
        {
            block_indices.push(idx);
            block_states.push(state);
        }
    }
    let resolved_block_sprites = host.block_sprites(&block_states);
    let mut item_block_sprite: Vec<Option<mod_api::SpriteRef>> = vec![None; stacks.len()];
    for (idx, bs) in block_indices.into_iter().zip(resolved_block_sprites) {
        if let Some(bs) = bs {
            item_block_sprite[idx] = bs
                .particle
                .or_else(|| bs.sides.iter().flatten().next().map(|f| f.sprite));
        }
    }
    let render_assets = host.render_assets();
    let mut sprite_rgb_cache: HashMap<String, Option<[u8; 3]>> = HashMap::new();

    let mut out = Vec::with_capacity(stacks.len());
    for ((resource_id, stack), sprite_ref) in stacks.into_iter().zip(item_block_sprite) {
        let mod_id = crate::api::ingredient::namespace_of(&resource_id).to_owned();
        let mod_name = loaded_mods
            .display_name(&mod_id)
            .unwrap_or(&mod_id)
            .to_lowercase();
        let display_name = host
            .hover_name(&stack)
            .map(|t| host.text_string(&t).to_lowercase())
            .unwrap_or_else(|_| resource_id.to_lowercase());

        let mut tags = Vec::new();
        if let Some(item_tags) = host.tags().item_tags(stack.item()) {
            for tag in item_tags {
                tags.push(tag.to_string().to_lowercase());
            }
        }

        let colors = sprite_ref
            .and_then(|sprite| dominant_color_name(render_assets, sprite, &mut sprite_rgb_cache))
            .map(|name| vec![name])
            .unwrap_or_default();

        let creative_tabs = item_tabs.get(&resource_id).cloned().unwrap_or_default();
        let entry = SearchEntry {
            display_name,
            aliases: Vec::new(),
            mod_id: mod_id.to_lowercase(),
            mod_name,
            resource_id: resource_id.to_lowercase(),
            tooltip: String::new(),
            tags,
            creative_tabs,
            colors,
        };
        out.push((TypedIngredient::Item(stack), entry));
    }
    out
}

/// JEI `ColorGetter`: compute nearest JEI colour name from an already-stitched block atlas sprite
/// (`RenderAssets::atlas_sprite_pixels`).
fn dominant_color_name(
    render_assets: &dyn mod_api::RenderAssets,
    sprite: mod_api::SpriteRef,
    cache: &mut HashMap<String, Option<[u8; 3]>>,
) -> Option<String> {
    let key = format!("{sprite:?}");
    let avg = *cache.entry(key).or_insert_with(|| {
        let pixels = render_assets.atlas_sprite_pixels(sprite).ok()?;
        average_opaque_rgb(&pixels.rgba)
    });
    let [r, g, b] = avg?;
    Some(nearest_jei_color_name(r, g, b).to_owned())
}

fn average_opaque_rgb(rgba: &[u8]) -> Option<[u8; 3]> {
    let (mut sr, mut sg, mut sb, mut count) = (0u64, 0u64, 0u64, 0u64);
    for px in rgba.as_chunks::<4>().0 {
        if px[3] >= 128 {
            sr += u64::from(px[0]);
            sg += u64::from(px[1]);
            sb += u64::from(px[2]);
            count += 1;
        }
    }
    if count == 0 {
        return None;
    }
    Some([(sr / count) as u8, (sg / count) as u8, (sb / count) as u8])
}

/// Nearest standard JEI colour name by Euclidean RGB distance (`ColorNamer`).
fn nearest_jei_color_name(r: u8, g: u8, b: u8) -> &'static str {
    const PALETTE: &[(&str, [u8; 3])] = &[
        ("white", [0xEE, 0xEE, 0xEE]),
        ("light gray", [0x99, 0x99, 0x99]),
        ("gray", [0x55, 0x55, 0x55]),
        ("black", [0x19, 0x19, 0x19]),
        ("red", [0xB0, 0x2E, 0x26]),
        ("orange", [0xF9, 0x80, 0x1D]),
        ("yellow", [0xFE, 0xD8, 0x3D]),
        ("lime", [0x80, 0xC7, 0x1F]),
        ("green", [0x5E, 0x7C, 0x16]),
        ("cyan", [0x16, 0x9C, 0x9C]),
        ("light blue", [0x3A, 0xB3, 0xDA]),
        ("blue", [0x3C, 0x44, 0xAA]),
        ("purple", [0x89, 0x32, 0xB8]),
        ("magenta", [0xC7, 0x4E, 0xBD]),
        ("pink", [0xF3, 0x8B, 0xAA]),
        ("brown", [0x83, 0x54, 0x32]),
    ];
    PALETTE
        .iter()
        .min_by_key(|(_, [pr, pg, pb])| {
            let dr = i32::from(r) - i32::from(*pr);
            let dg = i32::from(g) - i32::from(*pg);
            let db = i32::from(b) - i32::from(*pb);
            dr * dr + dg * dg + db * db
        })
        .map_or("gray", |(name, _)| *name)
}

/// JEI's built-in Vanilla plugin (`mezz.jei.library.plugins.vanilla.VanillaPlugin`).
pub struct VanillaPlugin;

impl JeiPlugin for VanillaPlugin {
    fn plugin_uid(&self) -> String {
        "jei:vanilla".to_owned()
    }

    fn register_categories(&self, reg: &mut CategoryRegistration) {
        reg.add_category(Arc::new(CraftingCategory));
        reg.add_category(Arc::new(CookingCategory::new(
            recipe_types::SMELTING,
            "gui.jei.category.smelting",
            200,
        )));
        reg.add_category(Arc::new(CookingCategory::new(
            recipe_types::BLASTING,
            "gui.jei.category.blasting",
            100,
        )));
        reg.add_category(Arc::new(CookingCategory::new(
            recipe_types::SMOKING,
            "gui.jei.category.smoking",
            100,
        )));
        reg.add_category(Arc::new(CookingCategory::new(
            recipe_types::CAMPFIRE_COOKING,
            "gui.jei.category.campfire",
            600,
        )));
        reg.add_category(Arc::new(StonecuttingCategory));
        reg.add_category(Arc::new(SmithingCategory));
        reg.add_category(Arc::new(BrewingCategory));
        reg.add_category(Arc::new(FuelCategory::new(
            recipe_types::SMELTING_FUEL,
            "gui.jei.category.fuel",
        )));
        reg.add_category(Arc::new(CompostingCategory));
        reg.add_category(Arc::new(InformationCategory));
    }

    fn register_recipes(&self, host: &dyn ClientHost, reg: &mut RecipeRegistration) {
        // Crafting
        let crafting: Vec<RegisteredRecipe> = host
            .recipes_of_type(recipe_types::CRAFTING)
            .iter()
            .filter_map(|r| convert_crafting_recipe(host, r))
            .collect();
        reg.add_registered_recipes(recipe_types::id(recipe_types::CRAFTING), crafting);

        // Cooking (smelting, blasting, smoking, campfire)
        for kind in [
            recipe_types::SMELTING,
            recipe_types::BLASTING,
            recipe_types::SMOKING,
            recipe_types::CAMPFIRE_COOKING,
        ] {
            let list: Vec<RegisteredRecipe> = host
                .recipes_of_type(kind)
                .iter()
                .filter_map(|r| convert_cooking_recipe(host, r))
                .collect();
            reg.add_registered_recipes(recipe_types::id(kind), list);
        }

        // Stonecutting
        let stonecutting: Vec<RegisteredRecipe> = host
            .recipes_of_type(recipe_types::STONECUTTING)
            .iter()
            .filter_map(|r| convert_stonecutting_recipe(host, r))
            .collect();
        reg.add_registered_recipes(recipe_types::id(recipe_types::STONECUTTING), stonecutting);

        // Smithing
        let smithing: Vec<RegisteredRecipe> = host
            .recipes_of_type(recipe_types::SMITHING)
            .iter()
            .filter_map(|r| convert_smithing_recipe(host, r))
            .collect();
        reg.add_registered_recipes(recipe_types::id(recipe_types::SMITHING), smithing);

        // Brewing (data-driven minecraft:brewing recipes)
        let brewing: Vec<RegisteredRecipe> = host
            .recipes_of_type(recipe_types::BREWING)
            .iter()
            .filter_map(|r| convert_brewing_recipe(host, r))
            .collect();
        reg.add_registered_recipes(recipe_types::id(recipe_types::BREWING), brewing);

        // Furnace Fuels & Compostables from item registry
        let mut fuels = Vec::new();
        let mut compostables = Vec::new();
        let bone_meal = item_stack_by_id(host, "minecraft:bone_meal", 1);
        for key in host.item_keys() {
            let Some(item_id) = key.id(host) else {
                continue;
            };
            if let Some(burn_ticks) = host.item_burn_time(key)
                && burn_ticks > 0
            {
                let items_smelted = burn_ticks as f32 / 200.0;
                fuels.push(RegisteredRecipe::new(
                    Some(format!("jei:fuel/{item_id}")),
                    SimpleRecipeData {
                        id: Some(format!("jei:fuel/{item_id}")),
                        inputs: vec![vec![ItemStack::of(key)]],
                        outputs: Vec::new(),
                        shapeless: false,
                        width: 1,
                        height: 1,
                        experience: None,
                        cooking_time: Some(burn_ticks as u32),
                        note: Some(Text::translate(
                            "gui.jei.category.fuel.smeltCount",
                            vec![Text::literal(format!("{items_smelted:.2}"))],
                        )),
                    },
                ));
            }
            if let Some(chance) = host.item_compost_chance(key)
                && chance > 0.0
            {
                let pct = (chance * 100.0).round() as i32;
                compostables.push(RegisteredRecipe::new(
                    Some(format!("jei:compost/{item_id}")),
                    SimpleRecipeData {
                        id: Some(format!("jei:compost/{item_id}")),
                        inputs: vec![vec![ItemStack::of(key)]],
                        outputs: bone_meal.iter().cloned().collect(),
                        shapeless: false,
                        width: 1,
                        height: 1,
                        experience: None,
                        cooking_time: None,
                        note: Some(Text::translate(
                            "gui.jei.category.compostable.chance",
                            vec![Text::literal(format!("{pct}"))],
                        )),
                    },
                ));
            }
        }
        reg.add_registered_recipes(recipe_types::id(recipe_types::SMELTING_FUEL), fuels);
        reg.add_registered_recipes(recipe_types::id(recipe_types::COMPOSTING), compostables);
    }

    fn register_recipe_catalysts(&self, _reg: &mut CatalystRegistration) {
        // Vanilla catalysts are registered with live ItemKeys in `register_vanilla_catalysts(host, reg)`.
    }

    fn register_recipe_transfer_handlers(&self, reg: &mut TransferRegistration) {
        // Reuse Sunrise's built-in server-authoritative transfer_recipe_id / transfer_recipe_check.
        reg.add_transfer_handler(Arc::new(VanillaCraftingTransferHandler {
            menu: Some("minecraft:crafting"),
        }));
        reg.add_transfer_handler(Arc::new(VanillaCraftingTransferHandler { menu: None }));
    }

    fn register_gui_handlers(&self, reg: &mut GuiHandlerRegistration) {
        // Vanilla container screen clickable progress arrows (exact vanilla GUI coordinates).
        reg.add_recipe_click_area(
            "minecraft:crafting",
            Rect2i::new(88, 32, 28, 23),
            vec![recipe_types::id(recipe_types::CRAFTING)],
        );
        reg.add_recipe_click_area(
            "minecraft:furnace",
            Rect2i::new(78, 32, 28, 23),
            vec![
                recipe_types::id(recipe_types::SMELTING),
                recipe_types::id(recipe_types::SMELTING_FUEL),
            ],
        );
        reg.add_recipe_click_area(
            "minecraft:blast_furnace",
            Rect2i::new(78, 32, 28, 23),
            vec![
                recipe_types::id(recipe_types::BLASTING),
                recipe_types::id(recipe_types::SMELTING_FUEL),
            ],
        );
        reg.add_recipe_click_area(
            "minecraft:smoker",
            Rect2i::new(78, 32, 28, 23),
            vec![
                recipe_types::id(recipe_types::SMOKING),
                recipe_types::id(recipe_types::SMELTING_FUEL),
            ],
        );
        reg.add_recipe_click_area(
            "minecraft:brewing_stand",
            Rect2i::new(97, 16, 14, 30),
            vec![recipe_types::id(recipe_types::BREWING)],
        );
        reg.add_recipe_click_area(
            "minecraft:smithing",
            Rect2i::new(68, 49, 22, 15),
            vec![recipe_types::id(recipe_types::SMITHING)],
        );
    }
}

/// Register vanilla workstation catalysts resolved against `host`'s item registry.
pub fn register_vanilla_catalysts(host: &dyn Host, reg: &mut CatalystRegistration) {
    let pairs = [
        (recipe_types::CRAFTING, "minecraft:crafting_table"),
        (recipe_types::SMELTING, "minecraft:furnace"),
        (recipe_types::SMELTING_FUEL, "minecraft:furnace"),
        (recipe_types::BLASTING, "minecraft:blast_furnace"),
        (recipe_types::SMOKING, "minecraft:smoker"),
        (recipe_types::CAMPFIRE_COOKING, "minecraft:campfire"),
        (recipe_types::CAMPFIRE_COOKING, "minecraft:soul_campfire"),
        (recipe_types::STONECUTTING, "minecraft:stonecutter"),
        (recipe_types::SMITHING, "minecraft:smithing_table"),
        (recipe_types::BREWING, "minecraft:brewing_stand"),
        (recipe_types::COMPOSTING, "minecraft:composter"),
    ];
    for (rtype, item_id) in pairs {
        if let Some(stack) = item_stack_by_id(host, item_id, 1) {
            reg.add_item_catalyst(recipe_types::id(rtype), stack);
        }
    }
}

fn ingredient_stacks(host: &dyn Host, ing: &Ingredient) -> Vec<ItemStack> {
    if !ing.order.is_empty() {
        return ing
            .order
            .iter()
            .filter_map(|id| item_stack_by_id(host, id, 1))
            .collect();
    }
    let mut items: Vec<&String> = ing.items.iter().collect();
    items.sort();
    items
        .into_iter()
        .filter_map(|id| item_stack_by_id(host, id, 1))
        .collect()
}

fn convert_crafting_recipe(host: &dyn Host, recipe: &Recipe) -> Option<RegisteredRecipe> {
    if recipe.results.is_empty() {
        return None;
    }
    let is_shapeless = recipe
        .json
        .get("type")
        .and_then(|v| v.as_str())
        .is_some_and(|t| t.ends_with("crafting_shapeless"));

    let (width, height, inputs) = if !is_shapeless
        && let Some(pattern) = recipe.json.get("pattern").and_then(|v| v.as_array())
    {
        let h = pattern.len().clamp(1, 3);
        let w = pattern
            .iter()
            .filter_map(|row| row.as_str().map(|s| s.chars().count()))
            .max()
            .unwrap_or(1)
            .clamp(1, 3);
        let mut grid = vec![Vec::new(); 9];
        let mut ing_iter = recipe.ingredients.iter();
        for (r, row) in pattern.iter().take(3).enumerate() {
            if let Some(row_str) = row.as_str() {
                for (c, ch) in row_str.chars().take(3).enumerate() {
                    if ch != ' '
                        && let Some(ing) = ing_iter.next()
                    {
                        grid[r * 3 + c] = ingredient_stacks(host, ing);
                    }
                }
            }
        }
        (w, h, grid)
    } else {
        let mut grid = vec![Vec::new(); 9];
        for (idx, ing) in recipe.ingredients.iter().take(9).enumerate() {
            grid[idx] = ingredient_stacks(host, ing);
        }
        (3, 3, grid)
    };

    Some(RegisteredRecipe::new(
        Some(recipe.id.clone()),
        SimpleRecipeData {
            id: Some(recipe.id.clone()),
            inputs,
            outputs: recipe.results.clone(),
            shapeless: is_shapeless,
            width,
            height,
            experience: None,
            cooking_time: None,
            note: None,
        },
    ))
}

fn convert_cooking_recipe(host: &dyn Host, recipe: &Recipe) -> Option<RegisteredRecipe> {
    if recipe.ingredients.is_empty() || recipe.results.is_empty() {
        return None;
    }
    Some(RegisteredRecipe::new(
        Some(recipe.id.clone()),
        SimpleRecipeData {
            id: Some(recipe.id.clone()),
            inputs: vec![ingredient_stacks(host, &recipe.ingredients[0])],
            outputs: recipe.results.clone(),
            shapeless: false,
            width: 1,
            height: 1,
            experience: recipe.experience,
            cooking_time: recipe.cooking_time,
            note: None,
        },
    ))
}

fn convert_stonecutting_recipe(host: &dyn Host, recipe: &Recipe) -> Option<RegisteredRecipe> {
    let Some(RecipeRule::Stonecutting { input, result }) = &recipe.rule else {
        return None;
    };
    Some(RegisteredRecipe::new(
        Some(recipe.id.clone()),
        SimpleRecipeData {
            id: Some(recipe.id.clone()),
            inputs: vec![ingredient_stacks(host, input)],
            outputs: vec![result.clone()],
            shapeless: false,
            width: 1,
            height: 1,
            experience: None,
            cooking_time: None,
            note: None,
        },
    ))
}

fn convert_smithing_recipe(host: &dyn Host, recipe: &Recipe) -> Option<RegisteredRecipe> {
    match &recipe.rule {
        Some(RecipeRule::SmithingTransform {
            template,
            base,
            addition,
            result,
        }) => {
            let out_item = result
                .item
                .clone()
                .or_else(|| base.order.first().cloned())?;
            let out_stack = item_stack_by_id(host, &out_item, result.count.max(1))?;
            Some(RegisteredRecipe::new(
                Some(recipe.id.clone()),
                SimpleRecipeData {
                    id: Some(recipe.id.clone()),
                    inputs: vec![
                        template
                            .as_ref()
                            .map(|t| ingredient_stacks(host, t))
                            .unwrap_or_default(),
                        ingredient_stacks(host, base),
                        addition
                            .as_ref()
                            .map(|a| ingredient_stacks(host, a))
                            .unwrap_or_default(),
                    ],
                    outputs: vec![out_stack],
                    shapeless: false,
                    width: 3,
                    height: 1,
                    experience: None,
                    cooking_time: None,
                    note: None,
                },
            ))
        }
        Some(RecipeRule::SmithingTrim {
            template,
            base,
            addition,
            ..
        }) => {
            let base_stacks = ingredient_stacks(host, base);
            let out = base_stacks.first()?.clone();
            Some(RegisteredRecipe::new(
                Some(recipe.id.clone()),
                SimpleRecipeData {
                    id: Some(recipe.id.clone()),
                    inputs: vec![
                        ingredient_stacks(host, template),
                        base_stacks,
                        ingredient_stacks(host, addition),
                    ],
                    outputs: vec![out],
                    shapeless: false,
                    width: 3,
                    height: 1,
                    experience: None,
                    cooking_time: None,
                    note: None,
                },
            ))
        }
        _ => None,
    }
}

fn convert_brewing_recipe(host: &dyn Host, recipe: &Recipe) -> Option<RegisteredRecipe> {
    let input_item = recipe
        .json
        .get("input")
        .and_then(|v| v.get("item").or(Some(v)))
        .and_then(|v| v.as_str())?;
    let reagent_item = recipe
        .json
        .get("reagent")
        .and_then(|v| v.get("item").or(Some(v)))
        .and_then(|v| v.as_str())?;
    let output_item = recipe
        .json
        .get("output")
        .and_then(|v| v.get("id").or(Some(v)))
        .and_then(|v| v.as_str())?;
    Some(RegisteredRecipe::new(
        Some(recipe.id.clone()),
        SimpleRecipeData {
            id: Some(recipe.id.clone()),
            inputs: vec![
                item_stack_by_id(host, input_item, 1).into_iter().collect(),
                item_stack_by_id(host, reagent_item, 1)
                    .into_iter()
                    .collect(),
            ],
            outputs: item_stack_by_id(host, output_item, 1).into_iter().collect(),
            shapeless: false,
            width: 2,
            height: 1,
            experience: None,
            cooking_time: None,
            note: None,
        },
    ))
}

struct CraftingCategory;
impl RecipeCategory for CraftingCategory {
    fn recipe_type(&self) -> RecipeTypeId {
        recipe_types::id(recipe_types::CRAFTING)
    }
    fn title(&self) -> Text {
        Text::translate("gui.jei.category.craftingTable", vec![])
    }
    fn width(&self) -> i32 {
        116
    }
    fn height(&self) -> i32 {
        54
    }
    fn set_recipe(
        &self,
        builder: &mut RecipeLayoutBuilder,
        recipe: &RegisteredRecipe,
        _focuses: &FocusGroup,
    ) {
        let Some(data) = recipe.downcast_ref::<SimpleRecipeData>() else {
            return;
        };
        if data.shapeless {
            builder.set_shapeless();
        }
        for row in 0..3 {
            for col in 0..3 {
                let idx = row * 3 + col;
                let slot = builder.add_input_slot(col as i32 * 18 + 1, row as i32 * 18 + 1);
                if let Some(stacks) = data.inputs.get(idx) {
                    slot.add_item_stacks(stacks.iter().cloned());
                }
            }
        }
        builder
            .add_output_slot(95, 19)
            .add_item_stacks(data.outputs.iter().cloned());
    }
    fn draw(
        &self,
        _recipe: &RegisteredRecipe,
        _slots: &[RecipeSlot],
        draw: &mut dyn DrawContext,
        origin: [f32; 2],
        _mouse: [f32; 2],
        _gui_ticks: i32,
    ) {
        draw.text(
            "->",
            [origin[0] + 64.0, origin[1] + 22.0],
            0xFF404040,
            false,
        );
    }
}

struct CookingCategory {
    id: &'static str,
    title_key: &'static str,
    default_time: u32,
}

impl CookingCategory {
    fn new(id: &'static str, title_key: &'static str, default_time: u32) -> Self {
        Self {
            id,
            title_key,
            default_time,
        }
    }
}

impl RecipeCategory for CookingCategory {
    fn recipe_type(&self) -> RecipeTypeId {
        recipe_types::id(self.id)
    }
    fn title(&self) -> Text {
        Text::translate(self.title_key, vec![])
    }
    fn width(&self) -> i32 {
        82
    }
    fn height(&self) -> i32 {
        54
    }
    fn set_recipe(
        &self,
        builder: &mut RecipeLayoutBuilder,
        recipe: &RegisteredRecipe,
        _focuses: &FocusGroup,
    ) {
        let Some(data) = recipe.downcast_ref::<SimpleRecipeData>() else {
            return;
        };
        if let Some(input) = data.inputs.first() {
            builder
                .add_input_slot(1, 1)
                .add_item_stacks(input.iter().cloned());
        }
        builder
            .add_output_slot(61, 19)
            .add_item_stacks(data.outputs.iter().cloned());
    }
    fn draw(
        &self,
        recipe: &RegisteredRecipe,
        _slots: &[RecipeSlot],
        draw: &mut dyn DrawContext,
        origin: [f32; 2],
        _mouse: [f32; 2],
        _gui_ticks: i32,
    ) {
        draw.text(
            "->",
            [origin[0] + 28.0, origin[1] + 22.0],
            0xFF404040,
            false,
        );
        if let Some(data) = recipe.downcast_ref::<SimpleRecipeData>() {
            let ticks = data.cooking_time.unwrap_or(self.default_time);
            let secs = ticks as f32 / 20.0;
            let time_label = format!("{secs:.1}s");
            draw.text(
                &time_label,
                [origin[0] + 44.0, origin[1] + 44.0],
                0xFF606060,
                false,
            );
            if let Some(xp) = data.experience
                && xp > 0.0
            {
                let xp_label = format!("{xp:.1} XP");
                draw.text(
                    &xp_label,
                    [origin[0] + 44.0, origin[1] + 2.0],
                    0xFF606060,
                    false,
                );
            }
        }
    }
}

struct StonecuttingCategory;
impl RecipeCategory for StonecuttingCategory {
    fn recipe_type(&self) -> RecipeTypeId {
        recipe_types::id(recipe_types::STONECUTTING)
    }
    fn title(&self) -> Text {
        Text::translate("gui.jei.category.stoneCutter", vec![])
    }
    fn width(&self) -> i32 {
        82
    }
    fn height(&self) -> i32 {
        34
    }
    fn set_recipe(
        &self,
        builder: &mut RecipeLayoutBuilder,
        recipe: &RegisteredRecipe,
        _focuses: &FocusGroup,
    ) {
        let Some(data) = recipe.downcast_ref::<SimpleRecipeData>() else {
            return;
        };
        if let Some(input) = data.inputs.first() {
            builder
                .add_input_slot(1, 9)
                .add_item_stacks(input.iter().cloned());
        }
        builder
            .add_output_slot(61, 9)
            .add_item_stacks(data.outputs.iter().cloned());
    }
    fn draw(
        &self,
        _recipe: &RegisteredRecipe,
        _slots: &[RecipeSlot],
        draw: &mut dyn DrawContext,
        origin: [f32; 2],
        _mouse: [f32; 2],
        _gui_ticks: i32,
    ) {
        draw.text(
            "->",
            [origin[0] + 30.0, origin[1] + 13.0],
            0xFF404040,
            false,
        );
    }
}

struct SmithingCategory;
impl RecipeCategory for SmithingCategory {
    fn recipe_type(&self) -> RecipeTypeId {
        recipe_types::id(recipe_types::SMITHING)
    }
    fn title(&self) -> Text {
        Text::translate("gui.jei.category.smithing", vec![])
    }
    fn width(&self) -> i32 {
        108
    }
    fn height(&self) -> i32 {
        28
    }
    fn set_recipe(
        &self,
        builder: &mut RecipeLayoutBuilder,
        recipe: &RegisteredRecipe,
        _focuses: &FocusGroup,
    ) {
        let Some(data) = recipe.downcast_ref::<SimpleRecipeData>() else {
            return;
        };
        for (i, x) in [1, 19, 37].into_iter().enumerate() {
            let slot = builder.add_input_slot(x, 6);
            if let Some(stacks) = data.inputs.get(i) {
                slot.add_item_stacks(stacks.iter().cloned());
            }
        }
        builder
            .add_output_slot(91, 6)
            .add_item_stacks(data.outputs.iter().cloned());
    }
    fn draw(
        &self,
        _recipe: &RegisteredRecipe,
        _slots: &[RecipeSlot],
        draw: &mut dyn DrawContext,
        origin: [f32; 2],
        _mouse: [f32; 2],
        _gui_ticks: i32,
    ) {
        draw.text(
            "->",
            [origin[0] + 64.0, origin[1] + 10.0],
            0xFF404040,
            false,
        );
    }
}

struct BrewingCategory;
impl RecipeCategory for BrewingCategory {
    fn recipe_type(&self) -> RecipeTypeId {
        recipe_types::id(recipe_types::BREWING)
    }
    fn title(&self) -> Text {
        Text::translate("gui.jei.category.brewing", vec![])
    }
    fn width(&self) -> i32 {
        114
    }
    fn height(&self) -> i32 {
        60
    }
    fn set_recipe(
        &self,
        builder: &mut RecipeLayoutBuilder,
        recipe: &RegisteredRecipe,
        _focuses: &FocusGroup,
    ) {
        let Some(data) = recipe.downcast_ref::<SimpleRecipeData>() else {
            return;
        };
        if let Some(input) = data.inputs.first() {
            builder
                .add_input_slot(1, 37)
                .add_item_stacks(input.iter().cloned());
        }
        if let Some(reagent) = data.inputs.get(1) {
            builder
                .add_input_slot(40, 3)
                .add_item_stacks(reagent.iter().cloned());
        }
        builder
            .add_output_slot(81, 3)
            .add_item_stacks(data.outputs.iter().cloned());
    }
    fn draw(
        &self,
        _recipe: &RegisteredRecipe,
        _slots: &[RecipeSlot],
        draw: &mut dyn DrawContext,
        origin: [f32; 2],
        _mouse: [f32; 2],
        _gui_ticks: i32,
    ) {
        draw.text("->", [origin[0] + 60.0, origin[1] + 7.0], 0xFF404040, false);
    }
}

struct FuelCategory {
    id: &'static str,
    title_key: &'static str,
}

impl FuelCategory {
    fn new(id: &'static str, title_key: &'static str) -> Self {
        Self { id, title_key }
    }
}

impl RecipeCategory for FuelCategory {
    fn recipe_type(&self) -> RecipeTypeId {
        recipe_types::id(self.id)
    }
    fn title(&self) -> Text {
        Text::translate(self.title_key, vec![])
    }
    fn width(&self) -> i32 {
        116
    }
    fn height(&self) -> i32 {
        34
    }
    fn set_recipe(
        &self,
        builder: &mut RecipeLayoutBuilder,
        recipe: &RegisteredRecipe,
        _focuses: &FocusGroup,
    ) {
        let Some(data) = recipe.downcast_ref::<SimpleRecipeData>() else {
            return;
        };
        if let Some(input) = data.inputs.first() {
            builder
                .add_input_slot(1, 9)
                .add_item_stacks(input.iter().cloned());
        }
    }
    fn draw(
        &self,
        recipe: &RegisteredRecipe,
        _slots: &[RecipeSlot],
        draw: &mut dyn DrawContext,
        origin: [f32; 2],
        _mouse: [f32; 2],
        _gui_ticks: i32,
    ) {
        if let Some(data) = recipe.downcast_ref::<SimpleRecipeData>()
            && let Some(note) = &data.note
        {
            draw.text(
                &text_plain_fallback(note),
                [origin[0] + 24.0, origin[1] + 13.0],
                0xFF404040,
                false,
            );
        }
    }
}

struct CompostingCategory;
impl RecipeCategory for CompostingCategory {
    fn recipe_type(&self) -> RecipeTypeId {
        recipe_types::id(recipe_types::COMPOSTING)
    }
    fn title(&self) -> Text {
        Text::translate("gui.jei.category.compostable", vec![])
    }
    fn width(&self) -> i32 {
        116
    }
    fn height(&self) -> i32 {
        34
    }
    fn set_recipe(
        &self,
        builder: &mut RecipeLayoutBuilder,
        recipe: &RegisteredRecipe,
        _focuses: &FocusGroup,
    ) {
        let Some(data) = recipe.downcast_ref::<SimpleRecipeData>() else {
            return;
        };
        if let Some(input) = data.inputs.first() {
            builder
                .add_input_slot(1, 9)
                .add_item_stacks(input.iter().cloned());
        }
    }
    fn draw(
        &self,
        recipe: &RegisteredRecipe,
        _slots: &[RecipeSlot],
        draw: &mut dyn DrawContext,
        origin: [f32; 2],
        _mouse: [f32; 2],
        _gui_ticks: i32,
    ) {
        if let Some(data) = recipe.downcast_ref::<SimpleRecipeData>()
            && let Some(note) = &data.note
        {
            draw.text(
                &text_plain_fallback(note),
                [origin[0] + 24.0, origin[1] + 13.0],
                0xFF404040,
                false,
            );
        }
    }
}

struct InformationCategory;
impl RecipeCategory for InformationCategory {
    fn recipe_type(&self) -> RecipeTypeId {
        recipe_types::id(recipe_types::INFORMATION)
    }
    fn title(&self) -> Text {
        Text::translate("gui.jei.category.itemInformation", vec![])
    }
    fn width(&self) -> i32 {
        160
    }
    fn height(&self) -> i32 {
        60
    }
    fn icon(&self) -> Option<CategoryIcon> {
        None
    }
    fn set_recipe(
        &self,
        builder: &mut RecipeLayoutBuilder,
        recipe: &RegisteredRecipe,
        _focuses: &FocusGroup,
    ) {
        let Some(data) = recipe.downcast_ref::<SimpleRecipeData>() else {
            return;
        };
        if let Some(input) = data.inputs.first() {
            builder
                .add_input_slot(72, 2)
                .add_item_stacks(input.iter().cloned());
        }
    }
    fn draw(
        &self,
        recipe: &RegisteredRecipe,
        _slots: &[RecipeSlot],
        draw: &mut dyn DrawContext,
        origin: [f32; 2],
        _mouse: [f32; 2],
        _gui_ticks: i32,
    ) {
        if let Some(data) = recipe.downcast_ref::<SimpleRecipeData>()
            && let Some(note) = &data.note
        {
            draw.text(
                &text_plain_fallback(note),
                [origin[0] + 4.0, origin[1] + 24.0],
                0xFF404040,
                false,
            );
        }
    }
}

struct VanillaCraftingTransferHandler {
    menu: Option<&'static str>,
}

impl RecipeTransferHandler for VanillaCraftingTransferHandler {
    fn menu_type(&self) -> Option<&str> {
        self.menu
    }
    fn recipe_type(&self) -> RecipeTypeId {
        recipe_types::id(recipe_types::CRAFTING)
    }
    fn check_transfer(
        &self,
        host: &mut dyn ClientHost,
        recipe: &RegisteredRecipe,
        _slots: &[RecipeSlot],
    ) -> Result<(), RecipeTransferError> {
        let Some(id) = recipe.id.as_deref() else {
            return Err(RecipeTransferError::Internal);
        };
        match host.transfer_recipe_check(id) {
            Some(check) if check.missing_cells.is_empty() => Ok(()),
            Some(check) => Err(RecipeTransferError::MissingSlots {
                message: Box::new(Text::translate(
                    "jei.tooltip.error.recipe.transfer.missing",
                    vec![],
                )),
                missing_slot_indices: check
                    .missing_cells
                    .into_iter()
                    .map(|c| c as usize)
                    .collect(),
            }),
            None => Err(RecipeTransferError::Internal),
        }
    }
    fn transfer(
        &self,
        host: &mut dyn ClientHost,
        recipe: &RegisteredRecipe,
        _slots: &[RecipeSlot],
        max_transfer: bool,
    ) -> Result<(), RecipeTransferError> {
        let Some(id) = recipe.id.as_deref() else {
            return Err(RecipeTransferError::Internal);
        };
        host.transfer_recipe_id(id, max_transfer);
        Ok(())
    }
}
