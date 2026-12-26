//! The `screen_closing` hooks and helpers: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The foreground `screen` is being replaced (`ScreenEvent.Closing`), after
    /// `screen_opening` let it. This includes a prompt or editor replaced by chat,
    /// an outgoing chat instance even when the new one has the same ID, and
    /// transitions between distinct vanilla Options subscreens (`options`,
    /// `video_settings`, `sound_options`, `controls`, `key_binds`, `mouse_settings`,
    /// `chat_options`, `accessibility_options`, `language_select`, `font_options`,
    /// `resource_packs`, `skin_customization`, `online_options`,
    /// `credits_and_attribution`, `hdr_calibration`).
    #[hook(
        receiver = "read",
        dispatch = "flat",
        side = "client",
        contract = "listen",
        neoforge = "ScreenEvent.Closing",
        event_per_listener = true,
        version = 3,
        cancellable = false
    )]
    fn screen_closing(screen: &ScreenView<'_>);
}
