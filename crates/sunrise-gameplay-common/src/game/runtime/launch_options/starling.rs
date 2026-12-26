//! Starling's part of launch_options.rs: what Starling adds there lives here, so a sync with
//! Sunrise meets only the `mod` line.
#![allow(clippy::wildcard_imports)]

#[allow(unused_imports)]
use super::*;

/// The signed-in account's name (sunrise-client's `accounts::player_name`), which sunrise-client
/// hands over at the start ([`set_account_name`]): this crate cannot reach that one.
static ACCOUNT_NAME: std::sync::OnceLock<fn() -> Option<String>> = std::sync::OnceLock::new();

/// Where [`Options::player_name`] asks for the signed-in account's name, before the offline name.
pub fn set_account_name(name: fn() -> Option<String>) {
    let _ = ACCOUNT_NAME.set(name);
}

/// The signed-in account's name, when the start handed over where to ask.
pub(super) fn starling_account_name() -> Option<String> {
    ACCOUNT_NAME.get().and_then(|name| name())
}
