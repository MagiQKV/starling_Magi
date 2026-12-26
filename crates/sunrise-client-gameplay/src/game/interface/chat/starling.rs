//! Starling's part of chat.rs, out of Sunrise's file (tools/starling/move_out.py): what Starling
//! adds there lives here, so a sync with Sunrise meets only the `mod` line.
#![allow(clippy::wildcard_imports)]

#[allow(unused_imports)]
use super::*;

impl crate::game::ClientGame<'_> {
    /// The whole input from the on-screen keyboard's editor (Android, game/touch/text_mirror.rs).
    pub(in crate::game) fn chat_set_text(&mut self, text: &str, cursor: usize, anchor: usize) {
        let m = Measure(&self.client.gui.atlas.font);
        let c = Commands {
            dispatcher: chat_tree(&self.client.remote),
            registries: &self.common.ui.registries,
        };
        if let Some(screen) = self.client.chat_ui.chat_screen.as_mut() {
            screen.set_text(&m, &c, text, cursor, anchor);
        }
    }

    /// The chat bar's Paste (touch.rs): the clipboard's text at the cursor, as Ctrl+V.
    pub(in crate::game) fn chat_paste(&mut self) {
        let m = Measure(&self.client.gui.atlas.font);
        let c = Commands {
            dispatcher: chat_tree(&self.client.remote),
            registries: &self.common.ui.registries,
        };
        if let Some(screen) = self.client.chat_ui.chat_screen.as_mut() {
            let paste = sunrise_client::clipboard::EditShortcut::Paste;
            screen.shortcut(&m, &c, paste, &mut self.client.clipboard.0);
        }
    }

    /// The pointer where the chat lays its parts out: over the on-screen keyboard the chat is
    /// drawn higher (`lift_over_keyboard`), so the point under a finger is that much lower in it.
    pub(super) fn chat_pointer(&self) -> (f32, f32) {
        let scale = self.client.renderer.0.as_ref().map_or(1.0, |r| {
            self.interface_batch([r.config.width, r.config.height])
                .scale
        });
        (
            self.client.cursor.0,
            self.client.cursor.1 + self.chat_lift(scale),
        )
    }
}
