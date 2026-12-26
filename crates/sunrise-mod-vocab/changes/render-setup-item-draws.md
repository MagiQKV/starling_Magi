# Custom render types' lightmap, outline and glint settings in item draws

A custom `RenderSetup` submitted through `SpecialModelSubmitOptions::with_render_type(SpecialModelRenderType::Custom(..))` now applies three more of its settings to the item quads, as vanilla 26.3's `RenderType.draw` and `OutlineBufferSource.getBuffer` do (part of #5786). No signature changed.

- `use_lightmap`: a render type without it binds no lightmap, so its quads are not lit by it in the world, and never sample it in the GUI, whatever `packed_light` says.
- `outline`: a glowing dropped item or item display outlines an `OutlineProperty::IsOutline` layer, which is drawn only into the outline and never as colour, and an `OutlineProperty::AffectsOutline` layer whose named texture binding (`Sampler0` unless named) exists. The outline is masked by the item atlas at the quads' untransformed UVs, so an atlas-sprite binding works. A layer whose mask is another texture draws no outline until render type texture bindings are wired (#5992). An `OutlineProperty::None` layer, or an `AffectsOutline` layer without its binding, adds nothing.
- `texture_transform`: `Glint`, `EntityGlint` and `ArmorEntityGlint` draw a glint-only pass. Its glint texture is sampled at `TextureTransform.setupGlintTexturing` of the model's own UVs, at scales 8, 0.5 and 0.16, as vanilla's glint render types are. `Offset` still moves the atlas UVs. A transform the renderer does not draw refuses the layer when it is submitted.

`RenderSetup::new` keeps vanilla's builder defaults, `use_lightmap` false and `outline` `None`. A custom render type that set neither is now unlit and does not glow. Call `.use_lightmap(true)` for quads lit by the world, and `.outline(OutlineProperty::AffectsOutline { texture: None })` with a `Sampler0` atlas-sprite binding for a layer that should glow.

`RenderSetup.pipeline` naming a mod pipeline is still not used by item draws (#5992).
