//! The controller's menu cursor in inventories: a crosshair whose centre is
//! the point it clicks, shipped in `sunrise_controllers`'s package assets
//! (overridable by a player's resource pack at `assets/sunrise/textures/gui/controller/crosshair_inv.png`).

use mod_api::{GuiBlitRegion, GuiCanvas, GuiDrawError, Identifier};

/// Resource-pack override texture path (checked first so existing packs win).
pub const OVERRIDE_TEXTURE: (&str, &str) = ("sunrise", "textures/gui/controller/crosshair_inv.png");
/// Built-in mod package texture path (fallback when no resource pack overrides it).
pub const PACKAGED_TEXTURE: (&str, &str) = (
    "sunrise_controllers",
    "textures/gui/controller/crosshair_inv.png",
);
/// The size it's drawn at in GUI pixels (an item's); its texture is twice that.
pub const DRAWN: f32 = 16.0;

/// Where to draw the cursor (top-left, GUI pixels) so its centre lands on
/// the GUI point `at`.
pub fn origin(at: (f32, f32)) -> (f32, f32) {
    (at.0 - DRAWN / 2.0, at.1 - DRAWN / 2.0)
}

/// Draw the crosshair centred on `at` using a resource-pack override at
/// `sunrise:textures/gui/controller/crosshair_inv.png` when present, falling back to
/// `sunrise_controllers:textures/gui/controller/crosshair_inv.png` and finally a crisp
/// procedural plus when no texture stack is loaded.
pub fn draw(canvas: &mut dyn GuiCanvas, at: (f32, f32)) {
    let (left, top) = origin(at);
    let dst = [left, top, DRAWN, DRAWN];
    let whole = GuiBlitRegion::new([0.0, 0.0], [1, 1], [1, 1]);
    if let Ok(id) = Identifier::from_parts(OVERRIDE_TEXTURE.0, OVERRIDE_TEXTURE.1)
        && canvas.texture(&id, dst, whole, 0xFFFF_FFFF).is_ok()
    {
        return;
    }
    if let Ok(id) = Identifier::from_parts(PACKAGED_TEXTURE.0, PACKAGED_TEXTURE.1)
        && canvas.texture(&id, dst, whole, 0xFFFF_FFFF).is_ok()
    {
        return;
    }
    // Headless / missing-texture fallback: crisp 11px white crosshair with 1px dark outline.
    let cx = at.0.floor();
    let cy = at.1.floor();
    let _: Result<(), GuiDrawError> = (|| {
        canvas.fill([cx - 6.0, cy - 1.0, 13.0, 3.0], 0xFF00_0000)?;
        canvas.fill([cx - 1.0, cy - 6.0, 3.0, 13.0], 0xFF00_0000)?;
        canvas.fill([cx - 5.0, cy, 11.0, 1.0], 0xFFFF_FFFF)?;
        canvas.fill([cx, cy - 5.0, 1.0, 11.0], 0xFFFF_FFFF)?;
        Ok(())
    })();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_origin_centers_on_point() {
        assert_eq!(origin((100.0, 50.0)), (92.0, 42.0));
        assert_eq!(DRAWN, 16.0);
    }
}
