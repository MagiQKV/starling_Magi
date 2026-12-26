//! Client visual-order text and styled measurements, outside drawing.
#![allow(unused_variables)]
use crate::*;

/// Read-only component resolution and access to the client tooltip font.
#[sunrise_mod_api_macros::host_area]
pub trait ClientTextClientHost {
    /// Side: client.
    /// `Component.getVisualOrderText()`: current-language, styled characters in
    /// visual order, including bidi shaping and mirroring. Available outside
    /// drawing, including client setup. Sink indices are UTF-16 offsets within
    /// the current directional and effective-style run, not within the input
    /// component tree. Independently set equal styles do not restart a run.
    /// Custom click IDs compare by namespace and path for grouping, without
    /// rewriting each character's returned click event.
    /// A resolved color is returned as uppercase `#RRGGBB`.
    /// Action keybinds resolve to their assigned keys as in `text_string`.
    /// In-memory text reads do not enforce the 512-node serialization depth cap
    /// or `ExtraCodecs` profile/property bounds.
    /// No NeoForge hook counterpart is documented.
    /// The visitor returns true to continue and false to stop. The result is true
    /// if the whole sequence was visited. Use `character.to_owned()` to retain it.
    #[forward_api_inputs]
    fn visit_text_visual_order(
        &self,
        text: &Text,
        visit: &mut dyn FnMut(VisualTextCharacterRef<'_>) -> bool,
    ) -> bool;

    /// Wrap with the active font as in `Font.split`, and lend each placed line in
    /// logical order. Returns the laid-out dimensions, even outside a draw.
    /// The wrapping width and all line positions and returned dimensions are in
    /// scaled GUI pixels. Clone a line's text to keep it after the visitor returns.
    /// Invalid layout geometry (including a non-finite scaled result) refuses before visiting
    /// any line; no line or character output cap applies.
    /// Use [`GuiCanvas::text_with_word_wrap`] for drawing a label without replaying its lines.
    #[forward_api_inputs]
    fn visit_text_lines(
        &self,
        text: &Text,
        spec: TextLayoutSpec,
        visit: &mut dyn FnMut(TextLine<'_>),
    ) -> Result<TextLayoutSize, TextLayoutError>;

    /// Side: client.
    /// `Font.width(FormattedText)`: the width of a component in unscaled GUI
    /// pixels, using the current language, styles and resource-pack fonts.
    /// Available outside a draw, including client setup and tooltip-component
    /// sizing. Like `ClientTooltipComponent.getWidth(Font)`, this measures with
    /// the rendering client's active font, not a font chosen by the mod.
    /// Build a [`Text`] component directly and lend it to this read.
    /// In-memory text reads do not enforce the 512-node serialization depth cap
    /// or `ExtraCodecs` profile/property bounds.
    #[forward_api_inputs]
    fn text_width(&self, text: &Text) -> i32;

    /// Side: client.
    /// `Font.split(FormattedText, width)`: wrap a component at `width` unscaled
    /// GUI pixels. Lines retain styles, resolve the current language and use
    /// the same active font as tooltip layout. Newlines force breaks; a width
    /// below one follows vanilla's one-pixel minimum, without rejecting input.
    /// Available outside drawing. In-memory text reads do not enforce the
    /// 512-node serialization depth cap or `ExtraCodecs` profile/property bounds.
    #[forward_api_inputs]
    #[forward_api_output]
    fn text_split(&self, text: &Text, width: i32) -> Vec<Text>;

    /// Side: client.
    /// `Language.isDefaultRightToLeft`, the flag `Font.isBidirectional` reads: whether the
    /// active language reads right to left (its `bidirectional` in a pack's `language`
    /// section), false for the default language. Lay out a row of GUI or tooltip pieces in
    /// reading order with it. Available outside drawing and outside a logged-in world,
    /// including client setup, as the other text reads are.
    fn language_right_to_left(&self) -> bool;

    /// Side: client.
    /// Lay `text` out once, as [`GuiCanvas::text`] and [`WorldDrawContext::text`] lay it out
    /// on every call (`Font.prepareText`, `Font.prepare8xTextOutline` with an outline and
    /// `Font.prepareBackground`: styles and `§` codes resolved in the current language,
    /// `Language.getVisualOrder`'s bidi reordering and Arabic joining, the glyph quads with
    /// their shadow, the outline's eight ringing copies and the backdrop), and keep the mesh
    /// for [`GuiCanvas::draw_text_mesh`] and [`WorldDrawContext::draw_text_mesh`]: a HUD line,
    /// a label or a lyric line drawn every frame but changed every few seconds. Vanilla lays
    /// text out on every draw; the mesh moves that work out of each frame's draw. Wrapped
    /// labels ([`GuiCanvas::text_with_word_wrap`]), [`DrawContext::text`] and name tags are
    /// still laid out on each draw.
    ///
    /// `options` are what [`WorldDrawContext::text`] takes. The GUI draw uses
    /// [`WorldTextOptions::at`], [`WorldTextOptions::color`] and [`WorldTextOptions::shadow`],
    /// the arguments of [`GuiCanvas::text`]; the world draw uses them all. Each draw makes
    /// exactly the vertices the per-frame call with the same text and options makes. Text with
    /// obfuscated characters, and GUI text with inline objects, is kept as text and laid out
    /// again at each draw, so obfuscated glyphs still change and player heads are still asked
    /// for as the per-frame calls do.
    ///
    /// Refuses, in this order: a non-finite [`WorldTextOptions::at`]
    /// ([`TextMeshError::NonFinite`]), a call inside a GUI drawing group
    /// ([`TextMeshError::InDrawGroup`]), and text [`GuiCanvas::text`] refuses
    /// ([`TextMeshError::Text`]), even for a mesh only the world draw will use, though
    /// [`WorldDrawContext::text`] draws such text. Each call lays the line out twice (once for
    /// the GUI, once for the world) and looks at every held mesh once, releasing those whose
    /// glyphs moved. The mesh is valid until [`TextMeshRef::destroy`], its mod's disabling, the
    /// next resource reload, a language change, or a move of the font's glyphs in the atlas;
    /// its draws then answer stale. Available outside drawing and outside a logged-in world,
    /// including client setup; a mesh made during client setup goes stale at the first resource
    /// load, and a host with no client game answers [`TextMeshError::Stale`].
    #[forward_api_inputs]
    fn prepare_text(
        &self,
        text: &Text,
        options: WorldTextOptions,
    ) -> Result<TextMeshRef, TextMeshError>;
}
