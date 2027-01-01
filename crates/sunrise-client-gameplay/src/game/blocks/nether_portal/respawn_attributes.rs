//! What a respawn's new player takes from the old one, and the server's attributes sent before its position.

/// The respawn in progress (`Game::portals`).
#[derive(Default)]
pub(in crate::game) struct RespawnAttributes {
    /// A respawn packet came: whether it keeps the modifiers.
    pub(in crate::game) keep_modifiers: Option<bool>,
}
