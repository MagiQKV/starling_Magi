//! JEI GUI handler traits (`IGuiContainerHandler`, `IGuiClickableArea`, `Rect2i`).

use super::ingredient::TypedIngredient;
use super::recipe::RecipeTypeId;
use mod_api::ScreenView;

/// Integer rectangle in GUI pixels (`net.minecraft.client.renderer.Rect2i` / `ImmutableRect2i`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect2i {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect2i {
    /// Construct a rectangle at `(x, y)` with `(width, height)`.
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Empty zero-sized rectangle.
    pub const EMPTY: Self = Self::new(0, 0, 0, 0);

    /// Convert from `[x, y, width, height]` float GUI bounds.
    pub fn from_f32(rect: [f32; 4]) -> Self {
        Self {
            x: rect[0].floor() as i32,
            y: rect[1].floor() as i32,
            width: rect[2].ceil().max(0.0) as i32,
            height: rect[3].ceil().max(0.0) as i32,
        }
    }

    /// Convert to `[x, y, width, height]` float GUI bounds.
    pub fn to_f32(self) -> [f32; 4] {
        [
            self.x as f32,
            self.y as f32,
            self.width as f32,
            self.height as f32,
        ]
    }

    /// True if width or height is non-positive.
    pub const fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    /// Right edge (`x + width`).
    pub const fn right(self) -> i32 {
        self.x + self.width
    }

    /// Bottom edge (`y + height`).
    pub const fn bottom(self) -> i32 {
        self.y + self.height
    }

    /// Whether point `(px, py)` lies inside `[x, x + width) x [y, y + height)`.
    pub fn contains(self, px: f32, py: f32) -> bool {
        !self.is_empty()
            && px >= self.x as f32
            && px < self.right() as f32
            && py >= self.y as f32
            && py < self.bottom() as f32
    }

    /// Whether two non-empty rectangles overlap.
    pub const fn intersects(self, other: Self) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }
}

/// Clickable region inside a container screen that opens one or more JEI recipe categories
/// (`IGuiClickableArea`), e.g. clicking the arrow in a Furnace opens Smelting recipes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClickableArea {
    /// Area in GUI-relative coordinates (relative to `screen.rect[0..2]`).
    pub area: Rect2i,
    /// Recipe categories opened when clicked.
    pub recipe_types: Vec<RecipeTypeId>,
}

impl ClickableArea {
    /// Create a clickable area opening `recipe_types`.
    pub fn new(area: Rect2i, recipe_types: Vec<RecipeTypeId>) -> Self {
        Self { area, recipe_types }
    }
}

/// Plugin handler customizing how JEI interacts with a container screen (`IGuiContainerHandler`).
pub trait GuiContainerHandler: Send + Sync {
    /// Return extra exclusion rectangles (in absolute GUI pixels) that JEI should avoid drawing over.
    fn extra_areas(&self, _screen: &ScreenView<'_>) -> Vec<Rect2i> {
        Vec::new()
    }

    /// Return clickable areas (relative to `screen.rect` top-left) that open JEI recipe categories.
    fn clickable_areas(
        &self,
        _screen: &ScreenView<'_>,
        _gui_mouse: [f32; 2],
    ) -> Vec<ClickableArea> {
        Vec::new()
    }

    /// Return a custom ingredient under the mouse (e.g. a fluid tank in a machine GUI).
    fn ingredient_under_mouse(
        &self,
        _screen: &ScreenView<'_>,
        _mouse: [f32; 2],
    ) -> Option<TypedIngredient> {
        None
    }
}
