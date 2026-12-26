//! JEI ingredient types, typed ingredients, and subtype interpretation.
//!
//! Mirrors `mezz.jei.api.ingredients.{IIngredientType, ITypedIngredient, ISubtypeInterpreter, ISubtypeManager}`.

use mod_api::text::TextContent;
use mod_api::{FluidIdentity, FluidStack, Host, Identifier, ItemStack, JavaString, Text};
use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

/// Stable identifier for a JEI ingredient type (e.g. `minecraft:item_stack`, `minecraft:fluid_stack`,
/// or a mod's custom type such as `mymod:mana`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IngredientTypeId(pub String);

impl IngredientTypeId {
    /// Built-in Minecraft `ItemStack` ingredient type (`VanillaTypes.ITEM_STACK`).
    pub const ITEM_STACK: &'static str = "minecraft:item_stack";
    /// Built-in Minecraft `FluidStack` ingredient type (`NeoForgeTypes.FLUID_STACK`).
    pub const FLUID_STACK: &'static str = "minecraft:fluid_stack";

    /// Create an ingredient type ID from a namespaced string (`namespace:path`).
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// The `minecraft:item_stack` type ID.
    pub fn item_stack() -> Self {
        Self(Self::ITEM_STACK.to_owned())
    }

    /// The `minecraft:fluid_stack` type ID.
    pub fn fluid_stack() -> Self {
        Self(Self::FLUID_STACK.to_owned())
    }

    /// Borrow the underlying string identifier.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for IngredientTypeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A custom mod-defined ingredient value registered via [`super::IngredientRegistration`].
#[derive(Clone)]
pub struct CustomIngredient {
    /// Ingredient type identifier (must match a registered [`IngredientTypeHandler`]).
    pub type_id: IngredientTypeId,
    /// Canonical resource identifier of this ingredient instance (e.g. `mymod:mana_orb`).
    pub id: String,
    /// Display name shown in tooltips and matched by search.
    pub display_name: Text,
    /// Owning mod namespace (used for `@mod` search).
    pub mod_id: String,
    /// Optional opaque typed payload for the registering mod's renderer/handler.
    pub data: Option<Arc<dyn Any + Send + Sync>>,
}

impl fmt::Debug for CustomIngredient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CustomIngredient")
            .field("type_id", &self.type_id)
            .field("id", &self.id)
            .field("display_name", &self.display_name)
            .field("mod_id", &self.mod_id)
            .finish()
    }
}

impl PartialEq for CustomIngredient {
    fn eq(&self, other: &Self) -> bool {
        self.type_id == other.type_id && self.id == other.id
    }
}

impl Eq for CustomIngredient {}

/// A JEI typed ingredient (`ITypedIngredient<?>`) shown in the item list, bookmarks, or recipe slots.
#[derive(Clone, Debug, PartialEq)]
pub enum TypedIngredient {
    /// A Minecraft item stack (`VanillaTypes.ITEM_STACK`).
    Item(ItemStack),
    /// A Minecraft fluid stack (`NeoForgeTypes.FLUID_STACK`).
    Fluid(FluidStack),
    /// A custom ingredient registered by a JEI plugin.
    Custom(CustomIngredient),
}

impl TypedIngredient {
    /// Wrap an [`ItemStack`].
    pub fn item(stack: ItemStack) -> Self {
        Self::Item(stack)
    }

    /// Wrap a [`FluidStack`].
    pub fn fluid(stack: FluidStack) -> Self {
        Self::Fluid(stack)
    }

    /// Wrap a [`CustomIngredient`].
    pub fn custom(custom: CustomIngredient) -> Self {
        Self::Custom(custom)
    }

    /// The ingredient's [`IngredientTypeId`].
    pub fn type_id(&self) -> IngredientTypeId {
        match self {
            Self::Item(_) => IngredientTypeId::item_stack(),
            Self::Fluid(_) => IngredientTypeId::fluid_stack(),
            Self::Custom(c) => c.type_id.clone(),
        }
    }

    /// Resolve the canonical namespaced resource ID using `host`.
    pub fn resource_id(&self, host: &dyn Host) -> String {
        match self {
            Self::Item(s) => s
                .item()
                .id(host)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{:?}", s.item())),
            Self::Fluid(f) => fluid_identity_id(host, &f.fluid),
            Self::Custom(c) => c.id.clone(),
        }
    }

    /// Resolve the owning mod namespace (`minecraft` when no colon is present).
    pub fn mod_id(&self, host: &dyn Host) -> String {
        match self {
            Self::Custom(c) => c.mod_id.clone(),
            _ => namespace_of(&self.resource_id(host)).to_owned(),
        }
    }

    /// Borrow the underlying [`ItemStack`], if this is an item ingredient.
    pub fn as_item(&self) -> Option<&ItemStack> {
        match self {
            Self::Item(s) => Some(s),
            _ => None,
        }
    }

    /// Borrow the underlying [`FluidStack`], if this is a fluid ingredient.
    pub fn as_fluid(&self) -> Option<&FluidStack> {
        match self {
            Self::Fluid(f) => Some(f),
            _ => None,
        }
    }

    /// Borrow the underlying [`CustomIngredient`], if this is a custom ingredient.
    pub fn as_custom(&self) -> Option<&CustomIngredient> {
        match self {
            Self::Custom(c) => Some(c),
            _ => None,
        }
    }
}

/// Resolve a [`FluidIdentity`] to its canonical string identifier.
pub fn fluid_identity_id(host: &dyn Host, identity: &FluidIdentity) -> String {
    match identity {
        FluidIdentity::Resolved(key) => key
            .id(host)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{key:?}")),
        FluidIdentity::Unresolved(u) => u.id().as_str().to_owned(),
        _ => "minecraft:empty".to_owned(),
    }
}

/// Extract plain text from a [`Text`] tree without requiring a live translation table.
pub fn text_plain_fallback(text: &Text) -> String {
    let mut out = String::new();
    append_text_plain(text, &mut out);
    out
}

fn append_text_plain(text: &Text, out: &mut String) {
    match &text.content {
        TextContent::Literal(s) => out.push_str(s),
        TextContent::Translatable { key, fallback, .. } => {
            out.push_str(fallback.as_deref().unwrap_or(key));
        }
        _ => {}
    }
    for child in &text.children {
        append_text_plain(child, out);
    }
}

/// Extract the namespace prefix before `:`, defaulting to `"minecraft"`.
pub fn namespace_of(id: &str) -> &str {
    id.split_once(':').map_or("minecraft", |(ns, _)| ns)
}

/// Context in which JEI asks for an ingredient's subtype UID (`UidContext`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UidContext {
    /// Comparing ingredients in the ingredient list or bookmarks (strict distinction).
    Ingredient,
    /// Comparing ingredients during recipe/usage lookups (may group equivalent variants).
    Recipe,
}

/// Distinguishes subtypes of an item or fluid based on components/NBT (`ISubtypeInterpreter`).
pub trait SubtypeInterpreter: Send + Sync {
    /// Return a stable subtype key for `ingredient` in `context`, or `None` for the default subtype.
    fn subtype_uid(&self, ingredient: &TypedIngredient, context: UidContext) -> Option<String>;
}

/// Handler and renderer for a custom JEI ingredient type (`IIngredientHelper` + `IIngredientRenderer`).
pub trait IngredientTypeHandler: Send + Sync {
    /// Unique identifier for this ingredient type.
    fn ingredient_type_id(&self) -> IngredientTypeId;

    /// Canonical display name for `ingredient`.
    fn display_name(&self, ingredient: &CustomIngredient) -> Text {
        ingredient.display_name.clone()
    }

    /// Unique subtype-aware key for deduplication and recipe lookup.
    fn unique_id(&self, ingredient: &CustomIngredient, _context: UidContext) -> String {
        format!("{}::{}", ingredient.type_id, ingredient.id)
    }

    /// Extra tooltip lines shown when hovering this ingredient.
    fn tooltip_lines(&self, ingredient: &CustomIngredient) -> Vec<Text> {
        vec![self.display_name(ingredient)]
    }

    /// Draw `ingredient` at `at` (`[x, y]` in GUI pixels) within a `size`x`size` slot.
    fn draw(
        &self,
        draw: &mut dyn mod_api::DrawContext,
        ingredient: &CustomIngredient,
        at: [f32; 2],
        size: f32,
    );
}

/// Computes stable lookup keys for ingredients using registered [`SubtypeInterpreter`]s (`ISubtypeManager`).
#[derive(Default)]
pub struct SubtypeManager {
    item_interpreters: HashMap<String, Arc<dyn SubtypeInterpreter>>,
    fluid_interpreters: HashMap<String, Arc<dyn SubtypeInterpreter>>,
}

impl SubtypeManager {
    /// Register an item subtype interpreter for `item_id` (e.g. `minecraft:potion`).
    pub fn register_item_subtype(
        &mut self,
        item_id: impl Into<String>,
        interpreter: Arc<dyn SubtypeInterpreter>,
    ) {
        self.item_interpreters.insert(item_id.into(), interpreter);
    }

    /// Register a fluid subtype interpreter for `fluid_id` (e.g. `mymod:potion_fluid`).
    pub fn register_fluid_subtype(
        &mut self,
        fluid_id: impl Into<String>,
        interpreter: Arc<dyn SubtypeInterpreter>,
    ) {
        self.fluid_interpreters.insert(fluid_id.into(), interpreter);
    }

    /// Compute the canonical lookup UID for `ingredient` in `context`.
    pub fn uid(
        &self,
        host: &dyn Host,
        ingredient: &TypedIngredient,
        context: UidContext,
    ) -> String {
        match ingredient {
            TypedIngredient::Item(stack) => {
                let item_id = stack
                    .item()
                    .id(host)
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{:?}", stack.item()));
                if let Some(interp) = self.item_interpreters.get(&item_id)
                    && let Some(sub) = interp.subtype_uid(ingredient, context)
                {
                    return format!("item:{item_id}#{sub}");
                }
                if let Some(sub) = default_item_subtype(&item_id, stack, context) {
                    return format!("item:{item_id}#{sub}");
                }
                format!("item:{item_id}")
            }
            TypedIngredient::Fluid(stack) => {
                let fluid_id = fluid_identity_id(host, &stack.fluid);
                if let Some(interp) = self.fluid_interpreters.get(&fluid_id)
                    && let Some(sub) = interp.subtype_uid(ingredient, context)
                {
                    return format!("fluid:{fluid_id}#{sub}");
                }
                format!("fluid:{fluid_id}")
            }
            TypedIngredient::Custom(c) => format!("custom:{}::{}", c.type_id, c.id),
        }
    }

    /// Parse a canonical identifier string, defaulting bare names to `minecraft:`.
    pub fn canonical_id(id: &str) -> String {
        if let Ok(parsed) = Identifier::parse(id) {
            parsed.to_string()
        } else if id.contains(':') {
            id.to_owned()
        } else {
            format!("minecraft:{id}")
        }
    }
}

/// Built-in vanilla subtype rules (potions, tipped arrows, enchanted books, goat horns, paintings).
fn default_item_subtype(item_id: &str, stack: &ItemStack, _context: UidContext) -> Option<String> {
    let nbt = stack.components()?.as_nbt();
    match item_id {
        "minecraft:potion"
        | "minecraft:splash_potion"
        | "minecraft:lingering_potion"
        | "minecraft:tipped_arrow" => {
            if let Some(tag) = nbt.get(&JavaString::from("minecraft:potion_contents")) {
                return Some(format!("potion:{tag:?}"));
            }
        }
        "minecraft:enchanted_book" => {
            if let Some(tag) = nbt.get(&JavaString::from("minecraft:stored_enchantments")) {
                return Some(format!("ench:{tag:?}"));
            }
        }
        "minecraft:goat_horn" => {
            if let Some(tag) = nbt.get(&JavaString::from("minecraft:instrument")) {
                return Some(format!("inst:{tag:?}"));
            }
        }
        "minecraft:painting" => {
            if let Some(tag) = nbt.get(&JavaString::from("minecraft:painting/variant")) {
                return Some(format!("paint:{tag:?}"));
            }
        }
        _ => {}
    }
    None
}
