//! Starling's part of saving_client.rs, out of Sunrise's file (tools/starling/move_out.py): what
//! Starling adds there lives here, so a sync with Sunrise meets only the `mod` line.
#![allow(clippy::wildcard_imports)]

#[allow(unused_imports)]
use super::*;
use sunrise_gameplay_common::game::integrated_common::IntegratedCommonGameExt1 as _;

impl crate::game::ClientGame<'_> {
    /// Starling: the focus goes first when the game leaves the screen on a phone (home, the recent
    /// apps, a call), before the window, and the system may end the process from then on: the
    /// world is saved at once, as Bedrock does.
    pub(in crate::game) fn save_when_focus_leaves(&mut self, event: &winit::event::WindowEvent) {
        if !cfg!(target_os = "android") {
            return;
        }
        if let winit::event::WindowEvent::Focused(focused) = event {
            // Out of focus but still on screen (a floating app over it, the recent apps, the
            // notification shade), the window keeps its surface and `suspended` never comes: the
            // sound goes with the focus, as the game pauses with it (Options' "Pause in the
            // Background", vanilla's pauseOnLostFocus). Turned off, the game plays on, heard.
            let pauses = self.client.settings.file.bool("pauseOnLostFocus");
            if *focused {
                self.client.saved_for_background = false;
                self.client.audio.0.resume_output();
            } else {
                self.save_for_background();
                if pauses {
                    self.client.audio.0.suspend_output();
                }
            }
        }
    }

    /// Starling: the game left the screen (Android: the focus went, or the window), and from now
    /// on the system may end the process without a word: the world is saved where it stands, once
    /// each time the game goes, as Bedrock does, and the log is flushed. It is the autosave's
    /// save (vanilla's when the pause menu opens), on the integrated server's thread between two
    /// ticks (`ServerGame::save_for_background_here`): the files go to the writer threads and
    /// nothing waits for them, neither the window nor Android's UI thread behind it. The log says
    /// when they are written.
    pub(in crate::game) fn save_for_background(&mut self) {
        if !std::mem::replace(&mut self.client.saved_for_background, true)
            && self.client.title.0.is_none()
            && self.client.pending_save.0.is_none()
            && self.client.integrated_starting.is_none()
            && self.client.pending_entry.0.is_none()
            && let Some(server) = &self.client.integrated
        {
            log::info!("Sunrise: saving the world, the game left the screen");
            // Out of sight the world waits as saved; the next frame pauses it or not again.
            if !self.is_published() {
                server.set_paused(true);
            }
            server.tell(sunrise_gameplay_common::game::owner_link::OwnerRequest::SaveForBackground);
        }
        sunrise_client::logging::flush();
    }
}
