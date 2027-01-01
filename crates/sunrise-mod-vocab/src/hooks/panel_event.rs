//! The `panel_event` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Panel event on mod `mod_id` (clicks, drags, keys, search, tabs, pages, actions, and v4 `SlotClicked` with `Option<Stack>` for extra wells); act on it when yours.
    #[hook(
        target = "sunrise_client_gameplay::game::native_hooks::base::ClientGame<'_>::native_panel_event",
        dispatch = "flat",
        side = "client",
        version = 4,
        contract = "listen",
        neoforge = "none (Sunrise-only; NeoForge has no counterpart)"
    )]
    fn panel_event(mod_id: &str, event: &PanelEvent);
}
