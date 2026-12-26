//! The `screen_render_post` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The open screen has drawn itself and its tooltips (`Screen.render`,
    /// the point of `ScreenEvent.Render.Post`): draw over it with
    /// `native_fill`, `native_sprite` and `native_text`, `screen.rect` being
    /// its container panel (or the whole window) and `screen.id` the screen
    /// it is. Once a frame on the window, never while playing with no screen;
    /// `&dyn ClientHost` reads and draws only while the screen reads the widget override table
    /// (change widgets from a tick, input or widget callback; the effect shows on the next frame).
    /// The Win and Options screens call it on their own path, after their drawing.
    ///
    /// The screens drawn over gameplay (a server dialog, the server pack,
    /// command, link and code-of-conduct prompts, a book, a sign editor) fire
    /// it once a frame after the topmost overlay draws and before context menus
    /// and toasts, with their `ScreenView.id` (`dialog`, `server_pack_prompt`,
    /// `command_prompt`, `link_prompt`, `code_of_conduct`, `book_view`,
    /// `book_edit`, `sign_editor`) and the whole window as `rect` (suppressing
    /// `screen_render_post` on any screen covered underneath). The title's own
    /// screens (`title`, `world_select`, `world_create`, `multiplayer`…) fire
    /// it too, their `screen.id` from the title state machine and the whole
    /// window their `rect`, when no dialog or prompt covers them.
    #[hook(
        target = "sunrise_client_gameplay::game::native_hooks::base::ClientGame<'_>::native_screen_render_post",
        receiver = "read",
        dispatch = "flat",
        side = "client",
        contract = "listen",
        neoforge = "ScreenEvent.Render.Post",
        version = 2,
        cancellable = false
    )]
    fn screen_render_post(draw: &mut dyn DrawContext, screen: &ScreenView<'_>);
}
