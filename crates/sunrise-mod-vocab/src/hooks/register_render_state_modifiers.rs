//! The `register_render_state_modifiers` hook: declarations the mod API generator reads (see
//! `hooks/mod.rs`).

pub trait Hooks {
    /// Register modifiers that attach typed data to [`EntityRenderState`] right after vanilla
    /// extraction, before host-less submission (`EntityRenderer::submit` and
    /// `EntityRenderLayer::submit`), matching NeoForge's `RegisterRenderStateModifiersEvent`.
    ///
    /// Asked once at client startup before the first resource load; each resource load resolves
    /// registered targets against the loaded entity types. Targets reuse [`LayerTarget`]
    /// (`LayerTarget::Entity(id)` or `LayerTarget::Player(model)`). Modifiers run once per entity
    /// draw in registration order with a read-only `&dyn ClientHost` and an optional live
    /// `EntityRef` (`None` for synthetic previews); both replacement renderers and entity layers
    /// read that same extracted state. No live entity borrow is kept across frames. A panicking
    /// modifier has its edits discarded and is disabled for the session with an error log and
    /// toast naming the mod, without affecting other modifiers. Native-only (not on wasm).
    #[notes = r#"Use `event.modifiers.register(target, Arc::new(modifier))` with a `LayerTarget`
(`LayerTarget::Entity("minecraft:zombie".into())` or `LayerTarget::Player(PlayerModel::Wide)`).
Create a shared `RenderDataKey<T>` once (cloned into your modifier and renderer/layer). Inside
`EntityRenderStateModifier::modify(host, entity, state)`, read whatever entity or world state your
renderer or layer needs and store plain owned values on `state` with
`state.set_render_data(&KEY, value)`. During host-less `EntityRenderer::submit` or
`EntityRenderLayer::submit`, read them back with `entity.render_data(&KEY)`. Each draw extracts
once into a fresh `EntityRenderState`, so data never leaks between entities or across frames."#]
    #[hook(
        receiver = "associated",
        dispatch = "flat",
        side = "client",
        contract = "listen",
        staged_surface = "modifiers",
        context = "registration",
        neoforge = "RegisterRenderStateModifiersEvent"
    )]
    fn register_render_state_modifiers(modifiers: &mut dyn RenderStateModifiers);
}
