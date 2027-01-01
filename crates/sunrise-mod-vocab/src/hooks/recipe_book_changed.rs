//! The `recipe_book_changed` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Fires client-side once per applied recipe book update (coalesced until player exists); re-query `known_recipes` and `recipe_book_ids` (distinct from `recipes_received`).
    #[hook(
        target = "sunrise_client_gameplay::game::native_hooks::base::ClientGame<'_>::native_recipe_book_changed",
        dispatch = "flat",
        side = "client",
        contract = "listen"
    )]
    fn recipe_book_changed();
}
