//! A controller button as the player sees it: Sunrise's own art shipped in
//! `sunrise_controllers` (`assets/sunrise_controllers/textures/gui/controller/`), with resource-pack
//! overrides at `assets/sunrise/textures/gui/controller/` taking precedence, falling back to the
//! label printed on the pad, in its colour, on a dark key. Whatever shows a button draws and
//! measures it here, from a [`Glyph`]: what the button does (`GlyphOf`), in the player's
//! [`Glyphs`].

use crate::gamepad::{Button, GlyphOf, GlyphStyle, MenuJob, PadSettings};
use mod_api::{GuiBlitRegion, GuiCanvas, GuiDrawError, Identifier, Text};

/// The art's height as drawn, in GUI pixels. Its texture is twice that, so it maps pixel for pixel
/// at GUI scale 2 and to whole pixels at 4.
const DRAWN_HEIGHT: f32 = 16.0;
/// The clear edge the art has all round.
const MARGIN: f32 = 2.0;
/// How tall a glyph shows, art or key: the text line and 2 above and below it.
pub const HEIGHT: f32 = DRAWN_HEIGHT - 2.0 * MARGIN;
/// How wide a face button's art shows; a declared button's label leaves it room.
pub const FACE_WIDTH: f32 = 12.0;

/// A picture of a button in a family (Auto reads as Xbox, as `Button::label` has it).
struct Art {
    family: GlyphStyle,
    button: Button,
    /// File stem (`xb_a`, `psx_cross`, `nx_b`, ...).
    #[cfg(test)]
    file: &'static str,
    /// Texture path under `assets/<namespace>/`.
    path: &'static str,
    /// Legacy sprite name reported by `/pad status` (`sunrise:gui/controller/<file>`).
    status_sprite: &'static str,
    /// Shipped PNG width in texels (32 for face/dpad/sticks/menu, 48 for bumpers/triggers).
    tex_width: u32,
}

macro_rules! art {
    ($($family:ident $button:ident $file:literal $tex_w:literal,)*) => {
        &[$(Art {
            family: GlyphStyle::$family,
            button: Button::$button,
            #[cfg(test)]
            file: $file,
            path: concat!("textures/gui/controller/", $file, ".png"),
            status_sprite: concat!("sunrise:gui/controller/", $file),
            tex_width: $tex_w,
        },)*]
    };
}

/// All 48 shipped button pictures (16 buttons × 3 families).
static ART: &[Art] = art![
    Xbox South "xb_a" 32,
    Xbox East "xb_b" 32,
    Xbox West "xb_x" 32,
    Xbox North "xb_y" 32,
    Xbox LeftBumper "xb_lb" 48,
    Xbox RightBumper "xb_rb" 48,
    Xbox LeftTrigger "xb_lt" 48,
    Xbox RightTrigger "xb_rt" 48,
    Xbox Select "xb_view" 32,
    Xbox Start "xb_menu" 32,
    Xbox LeftStick "xb_l3" 32,
    Xbox RightStick "xb_r3" 32,
    Xbox DPadUp "xb_up" 32,
    Xbox DPadDown "xb_down" 32,
    Xbox DPadLeft "xb_left" 32,
    Xbox DPadRight "xb_right" 32,
    PlayStation South "psx_cross" 32,
    PlayStation East "psx_circle" 32,
    PlayStation West "psx_square" 32,
    PlayStation North "psx_triangle" 32,
    PlayStation LeftBumper "psx_l1" 48,
    PlayStation RightBumper "psx_r1" 48,
    PlayStation LeftTrigger "psx_l2" 48,
    PlayStation RightTrigger "psx_r2" 48,
    PlayStation Select "psx_create" 32,
    PlayStation Start "psx_options" 32,
    PlayStation LeftStick "psx_l3" 32,
    PlayStation RightStick "psx_r3" 32,
    PlayStation DPadUp "psx_up" 32,
    PlayStation DPadDown "psx_down" 32,
    PlayStation DPadLeft "psx_left" 32,
    PlayStation DPadRight "psx_right" 32,
    Nintendo South "nx_b" 32,
    Nintendo East "nx_a" 32,
    Nintendo West "nx_y" 32,
    Nintendo North "nx_x" 32,
    Nintendo LeftBumper "nx_l" 48,
    Nintendo RightBumper "nx_r" 48,
    Nintendo LeftTrigger "nx_zl" 48,
    Nintendo RightTrigger "nx_zr" 48,
    Nintendo Select "nx_minus" 32,
    Nintendo Start "nx_plus" 32,
    Nintendo LeftStick "nx_l3" 32,
    Nintendo RightStick "nx_r3" 32,
    Nintendo DPadUp "nx_up" 32,
    Nintendo DPadDown "nx_down" 32,
    Nintendo DPadLeft "nx_left" 32,
    Nintendo DPadRight "nx_right" 32,
];

/// The glyphs a player sees: a pad family's art, and whether a Nintendo pad goes by its letters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glyphs {
    family: GlyphStyle,
    letters: bool,
}

impl Default for Glyphs {
    fn default() -> Self {
        Self::of(&PadSettings::default(), GlyphStyle::Auto)
    }
}

impl Glyphs {
    /// The glyphs for a pad of `family` under the player's settings.
    pub fn of(settings: &PadSettings, family: GlyphStyle) -> Self {
        let shown = settings.glyphs.resolve(family);
        Self {
            family: shown,
            letters: shown == GlyphStyle::Nintendo && settings.by_letter(family),
        }
    }

    /// The family the art comes from, for naming it ("Glyphs in use").
    pub fn family(self) -> GlyphStyle {
        self.family
    }

    /// The family whose print shows `part`, and the button on the pad that plays it.
    fn on_pad(self, part: Button) -> (GlyphStyle, Button) {
        let button = if self.letters { part.by_letter() } else { part };
        (self.family, button)
    }
}

/// A glyph ready to draw: the part a button plays, in a player's [`Glyphs`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glyph {
    part: Button,
    glyphs: Glyphs,
}

impl Glyph {
    /// The glyph for `of` on these settings, in `glyphs`. None while a gameplay action is unbound.
    pub fn of(of: GlyphOf, settings: &PadSettings, glyphs: Glyphs) -> Option<Self> {
        let part = of.button(settings)?;
        Some(Self { part, glyphs })
    }

    /// A menu job's glyph: menus aren't rebindable, so it is always there.
    pub fn menu(job: MenuJob, glyphs: Glyphs) -> Self {
        Self {
            part: job.button(),
            glyphs,
        }
    }

    /// The part this glyph is for (what the pad reads, after any letters), for `/pad status`.
    pub fn part(self) -> Button {
        self.part
    }

    /// What is printed on the button that plays the part: in letter mode, that button's letter.
    pub fn label(self) -> &'static str {
        let (family, button) = self.glyphs.on_pad(self.part);
        printed(button, family)
    }

    /// The colour (RGB) of the button that plays the part.
    pub fn color(self) -> [u8; 3] {
        let (family, button) = self.glyphs.on_pad(self.part);
        colour(button, family)
    }

    /// Its art entry.
    fn art(self) -> Option<&'static Art> {
        let (family, button) = self.glyphs.on_pad(self.part);
        find(button, family)
    }

    /// The sprite identifier reported in `/pad status`.
    pub fn status_sprite(self) -> Option<&'static str> {
        self.art().map(|a| a.status_sprite)
    }
}

/// What is printed on a button of a pad family (`Auto` reads as Xbox).
fn printed(button: Button, style: GlyphStyle) -> &'static str {
    let i = button as usize;
    match style {
        GlyphStyle::PlayStation => [
            "×", "○", "□", "△", "L1", "R1", "L2", "R2", "Create", "Options", "L3", "R3", "↑", "↓",
            "←", "→",
        ][i],
        GlyphStyle::Nintendo => [
            "B", "A", "Y", "X", "L", "R", "ZL", "ZR", "−", "+", "LS", "RS", "↑", "↓", "←", "→",
        ][i],
        GlyphStyle::Xbox | GlyphStyle::Auto => [
            "A", "B", "X", "Y", "LB", "RB", "LT", "RT", "View", "Menu", "LS", "RS", "↑", "↓", "←",
            "→",
        ][i],
    }
}

/// The glyph's colour (RGB): face buttons in their family's colours, the rest white.
fn colour(button: Button, style: GlyphStyle) -> [u8; 3] {
    let face = match button {
        Button::South => 0,
        Button::East => 1,
        Button::West => 2,
        Button::North => 3,
        _ => return [255, 255, 255],
    };
    match style {
        GlyphStyle::PlayStation => [
            [124, 178, 232],
            [235, 110, 110],
            [222, 145, 205],
            [92, 205, 170],
        ][face],
        GlyphStyle::Nintendo => [255, 255, 255],
        GlyphStyle::Xbox | GlyphStyle::Auto => [
            [110, 200, 90],
            [235, 90, 80],
            [80, 150, 240],
            [240, 200, 60],
        ][face],
    }
}

/// The picture of a button in a family.
fn find(button: Button, style: GlyphStyle) -> Option<&'static Art> {
    let family = match style {
        GlyphStyle::Auto => GlyphStyle::Xbox,
        family => family,
    };
    ART.iter()
        .find(|art| art.family == family && art.button == button)
}

/// How wide the art shows: half its texture less its margin.
fn art_width(art: &Art) -> f32 {
    art.tex_width as f32 / 2.0 - 2.0 * MARGIN
}

/// How wide the glyph shows, in GUI pixels.
pub fn width(glyph: Glyph) -> f32 {
    match glyph.art() {
        Some(art) => art_width(art),
        None => glyph.label().chars().count() as f32 * 6.0 + 4.0,
    }
}

/// What the glyph covers with its label's text at `(x, y)`: `[x, y, w, h]` in GUI pixels.
pub fn rect(glyph: Glyph, x: f32, y: f32) -> [f32; 4] {
    [x - 1.0, y - 2.0, width(glyph), HEIGHT]
}

/// Draw the glyph over the 8-pixel text line at `(x, y)` tinted by `alpha` (0..=1),
/// checking a resource-pack override at `sunrise:textures/gui/controller/<file>.png` first,
/// then `sunrise_controllers:textures/gui/controller/<file>.png`, and finally a dark key pill.
pub fn draw(canvas: &mut dyn GuiCanvas, glyph: Glyph, x: f32, y: f32, alpha: f32) {
    let [left, top, wide, tall] = rect(glyph, x, y);
    let a = ((alpha.clamp(0.0, 1.0) * 255.0).round() as u32) << 24;
    if a == 0 {
        return;
    }
    let tint = a | 0x00FF_FFFF;
    if let Some(art) = glyph.art() {
        let dst = [
            left - MARGIN,
            top - MARGIN,
            wide + 2.0 * MARGIN,
            tall + 2.0 * MARGIN,
        ];
        let whole = GuiBlitRegion::new([0.0, 0.0], [1, 1], [1, 1]);
        if let Ok(override_id) = Identifier::from_parts("sunrise", art.path)
            && canvas.texture(&override_id, dst, whole, tint).is_ok()
        {
            return;
        }
        if let Ok(builtin_id) = Identifier::from_parts("sunrise_controllers", art.path)
            && canvas.texture(&builtin_id, dst, whole, tint).is_ok()
        {
            return;
        }
    }
    // Text-pill fallback when no texture is available (e.g., headless or custom pack removal).
    let [r, g, b] = glyph.color();
    let bg = a | 0x0028_2828;
    let fg = a | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
    let _: Result<(), GuiDrawError> = (|| {
        canvas.fill([left, top, wide, tall], bg)?;
        canvas.text(&Text::literal(glyph.label()), [x + 1.0, y], fg, false)?;
        Ok(())
    })();
}

/// All shipped art filenames (without `.png`), for packaging and asset verification tests.
#[cfg(test)]
pub(crate) fn shipped_files() -> Vec<(&'static str, u32)> {
    ART.iter().map(|a| (a.file, a.tex_width)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::client::hud_layout::{Blend, PoseOp};
    use mod_api::{
        FluidStack, GuiEntity, GuiEntityView, GuiSpriteRegion, GuiVertex, ItemStack,
        TextLayoutSize, TextLayoutSpec, TextMeshRef,
    };

    fn settings(letters: bool) -> PadSettings {
        PadSettings::parse(&format!("glyphs:auto\nnintendoLetters:{letters}\n"))
    }

    fn g(part: Button, family: GlyphStyle) -> Glyph {
        Glyph {
            part,
            glyphs: Glyphs::of(&settings(false), family),
        }
    }

    fn file(button: Button, style: GlyphStyle) -> Option<&'static str> {
        find(button, style).map(|a| a.file)
    }

    /// Minimal mock `GuiCanvas` recording which textures were attempted and which succeeded.
    struct MockCanvas {
        available: Vec<String>,
        tried: Vec<String>,
        drawn_textures: Vec<(String, [f32; 4])>,
        fills: Vec<[f32; 4]>,
    }

    impl MockCanvas {
        fn new(available: &[&str]) -> Self {
            Self {
                available: available.iter().map(|s| (*s).to_owned()).collect(),
                tried: Vec::new(),
                drawn_textures: Vec::new(),
                fills: Vec::new(),
            }
        }
    }

    impl GuiCanvas for MockCanvas {
        fn size(&self) -> [f32; 2] {
            [640.0, 480.0]
        }
        fn scope(
            &mut self,
            _: &[PoseOp],
            _: Option<[f32; 4]>,
            draw: &mut dyn FnMut(&mut dyn GuiCanvas) -> Result<(), GuiDrawError>,
        ) -> Result<(), GuiDrawError> {
            draw(self)
        }
        fn fill(&mut self, rect: [f32; 4], _: u32) -> Result<(), GuiDrawError> {
            self.fills.push(rect);
            Ok(())
        }
        fn fill_gradient(&mut self, _: [f32; 4], _: u32, _: u32) -> Result<(), GuiDrawError> {
            Ok(())
        }
        fn end_portal(&mut self, _: [f32; 4]) -> Result<(), GuiDrawError> {
            Ok(())
        }
        fn fluid(&mut self, _: &FluidStack, _: [f32; 4]) -> Result<(), GuiDrawError> {
            Ok(())
        }
        fn triangles(&mut self, _: &[[GuiVertex; 3]]) -> Result<(), GuiDrawError> {
            Ok(())
        }
        fn text(&mut self, _: &Text, _: [f32; 2], _: u32, _: bool) -> Result<(), GuiDrawError> {
            Ok(())
        }
        fn draw_text_mesh(&mut self, _: TextMeshRef, _: u32) -> Result<(), GuiDrawError> {
            Ok(())
        }
        fn text_with_word_wrap(
            &mut self,
            _: &Text,
            _: [f32; 2],
            _: TextLayoutSpec,
            _: u32,
            _: bool,
        ) -> Result<TextLayoutSize, GuiDrawError> {
            Err(GuiDrawError::Unavailable)
        }
        fn item(&mut self, _: &ItemStack, _: [f32; 2], _: i32) -> Result<(), GuiDrawError> {
            Ok(())
        }
        fn item_tinted(
            &mut self,
            _: &ItemStack,
            _: [f32; 2],
            _: i32,
            _: u32,
        ) -> Result<(), GuiDrawError> {
            Ok(())
        }
        fn item_decorations(
            &mut self,
            _: &ItemStack,
            _: [f32; 2],
            _: Option<&str>,
        ) -> Result<(), GuiDrawError> {
            Ok(())
        }
        fn blit_sprite(
            &mut self,
            _: &str,
            _: [f32; 4],
            _: Option<GuiSpriteRegion>,
            _: u32,
            _: Blend,
        ) -> Result<(), GuiDrawError> {
            Err(GuiDrawError::UnknownSprite)
        }
        fn atlas_sprite(&mut self, _: &str, _: [f32; 4], _: u32) -> Result<(), GuiDrawError> {
            Err(GuiDrawError::UnknownSprite)
        }
        fn blit(
            &mut self,
            _: &str,
            _: [f32; 4],
            _: GuiBlitRegion,
            _: u32,
            _: Blend,
        ) -> Result<(), GuiDrawError> {
            Err(GuiDrawError::UnknownTexture)
        }
        fn texture(
            &mut self,
            id: &Identifier,
            dst: [f32; 4],
            _: GuiBlitRegion,
            _: u32,
        ) -> Result<(), GuiDrawError> {
            let s = id.as_str().to_owned();
            self.tried.push(s.clone());
            if self.available.iter().any(|a| a == &s) {
                self.drawn_textures.push((s, dst));
                Ok(())
            } else {
                Err(GuiDrawError::UnknownTexture)
            }
        }
        fn player_face(
            &mut self,
            _: u128,
            _: [f32; 2],
            _: f32,
            _: bool,
            _: bool,
            _: u32,
        ) -> Result<(), GuiDrawError> {
            Ok(())
        }
        fn entity(&mut self, _: &GuiEntity, _: GuiEntityView) -> Result<(), GuiDrawError> {
            Ok(())
        }
    }

    #[test]
    fn xbox_playstation_and_nintendo_map_every_button_to_its_family_file() {
        for (style, prefix) in [
            (GlyphStyle::Xbox, "xb_"),
            (GlyphStyle::PlayStation, "psx_"),
            (GlyphStyle::Nintendo, "nx_"),
        ] {
            for button in Button::ALL {
                let name = file(button, style).unwrap_or_else(|| panic!("{button:?}"));
                assert!(name.starts_with(prefix), "{name}");
            }
        }
        assert_eq!(file(Button::South, GlyphStyle::Auto), Some("xb_a"));
        assert_eq!(
            file(Button::South, GlyphStyle::PlayStation),
            Some("psx_cross")
        );
        assert_eq!(file(Button::South, GlyphStyle::Nintendo), Some("nx_b"));
        assert_eq!(file(Button::East, GlyphStyle::Nintendo), Some("nx_a"));
    }

    #[test]
    fn art_widths_match_shipped_textures_and_rectangles_centre_on_text_line() {
        assert_eq!(width(g(Button::South, GlyphStyle::Xbox)), 12.0);
        assert_eq!(width(g(Button::LeftBumper, GlyphStyle::Xbox)), 20.0);
        assert_eq!(width(g(Button::LeftTrigger, GlyphStyle::Nintendo)), 20.0);
        assert_eq!(
            rect(g(Button::South, GlyphStyle::Xbox), 10.0, 20.0),
            [9.0, 18.0, 12.0, 12.0]
        );
    }

    #[test]
    fn resource_pack_override_wins_over_builtin_package_and_missing_falls_back_to_pill() {
        let south = g(Button::South, GlyphStyle::Xbox);
        let override_tex = "sunrise:textures/gui/controller/xb_a.png";
        let builtin_tex = "sunrise_controllers:textures/gui/controller/xb_a.png";

        // 1. Resource pack override present: tries `sunrise:` first and wins.
        let mut c = MockCanvas::new(&[override_tex, builtin_tex]);
        draw(&mut c, south, 10.0, 20.0, 1.0);
        assert_eq!(c.tried, [override_tex]);
        assert_eq!(c.drawn_textures.len(), 1);
        assert_eq!(c.drawn_textures[0].0, override_tex);
        assert_eq!(c.drawn_textures[0].1, [7.0, 16.0, 16.0, 16.0]);
        assert!(c.fills.is_empty());

        // 2. No resource pack override: falls back to built-in `sunrise_controllers:`.
        let mut c = MockCanvas::new(&[builtin_tex]);
        draw(&mut c, south, 10.0, 20.0, 1.0);
        assert_eq!(c.tried, [override_tex, builtin_tex]);
        assert_eq!(c.drawn_textures.len(), 1);
        assert_eq!(c.drawn_textures[0].0, builtin_tex);
        assert!(c.fills.is_empty());

        // 3. Neither texture present: falls back to text key pill.
        let mut c = MockCanvas::new(&[]);
        draw(&mut c, south, 10.0, 20.0, 1.0);
        assert!(c.drawn_textures.is_empty());
        assert_eq!(c.fills, vec![[9.0, 18.0, 12.0, 12.0]]);
    }

    #[test]
    fn letter_mode_shows_the_button_that_plays_each_part() {
        let letters = Glyphs::of(&settings(true), GlyphStyle::Nintendo);
        let label = |job| Glyph::menu(job, letters).label();
        assert_eq!(label(MenuJob::Confirm), "A");
        assert_eq!(label(MenuJob::Back), "B");
        assert_eq!(label(MenuJob::Alternate), "X");
        assert_eq!(label(MenuJob::Extra), "Y");
        assert_eq!(
            Glyph::menu(MenuJob::Confirm, letters).status_sprite(),
            Some("sunrise:gui/controller/nx_a")
        );
    }

    #[test]
    fn rebinding_an_action_changes_its_glyph() {
        let mut s = settings(false);
        let xbox = Glyphs::of(&s, GlyphStyle::Xbox);
        let jump = GlyphOf::Bound("key.jump");
        let before = Glyph::of(jump, &s, xbox).unwrap();
        s.bind("key.jump", Some(Button::North));
        let after = Glyph::of(jump, &s, xbox).unwrap();
        assert_ne!(before.label(), after.label());
        assert_eq!(after.label(), "Y");
        s.bind("key.jump", None);
        assert_eq!(Glyph::of(jump, &s, xbox), None);
    }
}
