//! Starling's part of lan_screen.rs, out of Sunrise's file (tools/starling/move_out.py): what Starling
//! adds there lives here, so a sync with Sunrise meets only the `mod` line.
#![allow(clippy::wildcard_imports)]

#[allow(unused_imports)]
use super::*;

impl crate::game::ClientGame<'_> {
    /// Starling: the game rules' screen while it is open, for the keyboard's editor on Android
    /// (touch/text_mirror.rs).
    pub(in crate::game) fn world_rules(&mut self) -> Option<&mut RulesScreen> {
        self.client.world_options.0.as_mut()?.rules.as_mut()
    }
    /// Starling: the LAN port's box while it takes the keys, for the keyboard's editor on Android.
    pub(in crate::game) fn world_options_port(&mut self) -> Option<&mut EditBox> {
        match self.client.world_options.0.as_mut() {
            Some(o) if o.port.focused && o.view == View::Options => Some(&mut o.port),
            _ => None,
        }
    }
}
