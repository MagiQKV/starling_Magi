//! The `register_render_controls` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Claim at client registration that this enabled mod provides render controls, by pushing
    /// `()` onto `event.providers`.
    ///
    /// Saved non-vanilla render overrides (`sunrise-graphics.txt` and extended render distance)
    /// apply only when at least one enabled mod answers this hook, before the worker pool and
    /// renderer are created; otherwise engine defaults apply. Answering the hook is the claim.
    #[hook(
        target = "sunrise_gameplay_common::game::native_hooks::register_render_controls::native_register_render_controls",
        receiver = "associated",
        dispatch = "flat",
        side = "client",
        contract = "collect",
        out = "providers",
        context = "registration",
        answered_by = "mod"
    )]
    fn register_render_controls(providers: &mut Vec<Answered<()>>);
}
