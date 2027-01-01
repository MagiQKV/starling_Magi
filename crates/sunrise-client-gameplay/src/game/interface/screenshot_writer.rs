//! PNG encoding follows the owning-thread screenshot hook, never the frame thread.
use crate::game::ClientGame;
use std::path::PathBuf;
use sunrise_client::gfx::{PendingScreenshot, ScreenshotSave};
use sunrise_game_data::text::Text;

pub struct ScreenshotWrite {
    save: ScreenshotSave,
    message: Option<Text>,
    chat: bool,
}

impl ScreenshotWrite {
    pub(in crate::game) fn start(
        pending: PendingScreenshot,
        destination: Option<(PathBuf, String)>,
        message: Option<Text>,
        chat: bool,
    ) -> Self {
        Self {
            save: pending.save_background(destination),
            message,
            chat,
        }
    }
}

#[cfg(feature = "client")]
impl ClientGame<'_> {
    pub(in crate::game) fn poll_screenshot_writes(&mut self, lp: &mut crate::game::ClientTurn) {
        let mut index = 0;
        while index < self.client.chat_ui.screenshot_writes.len() {
            let Some((path, result)) = self.client.chat_ui.screenshot_writes[index]
                .save
                .try_complete()
            else {
                index += 1;
                continue;
            };
            let write = self.client.chat_ui.screenshot_writes.remove(index);
            if write.chat {
                self.client
                    .chat_ui
                    .screenshot_messages
                    .retain(|path| *path != write.save.original);
                self.client.chat_ui.screenshot_messages.insert(0, path);
                self.finish_screenshot(lp, &result, write.message);
            } else if let Err(error) = result {
                log::warn!("Sunrise: couldn't save the world icon: {error}");
            }
        }
    }
}
