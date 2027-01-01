//! Starling's part of play_input.rs, out of Sunrise's file (tools/starling/move_out.py): what Starling
//! adds there lives here, so a sync with Sunrise meets only the `mod` line.
#![allow(clippy::wildcard_imports)]

#[allow(unused_imports)]
use super::*;

impl crate::game::ClientGame<'_> {
    // Android's alone; the desktop build doesn't reach it.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    /// Starling: a key from the touch controls, the on-screen keyboard or a custom binding. These
    /// come with no window event, which queues a tick mapping's click by its slot
    /// (`mapped_key_event`), so the click of the key's mapping (drop, swap hands, inventory, the
    /// hotbar...) is queued here, as `key_pressed` did for them before the sync with Sunrise.
    pub(in crate::game) fn mobile_mapped_key(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: KeyCode,
        down: bool,
        raw: KeyCode,
    ) -> Result<()> {
        self.mapped_key(lp, key, down, false, raw, Source::Keyboard)?;
        // As `mapped_key_event_from`: a mod's mappings screen holds the click (the replay's
        // playback, which held it too, left with sync 3).
        if down
            && !self.mod_mappings_screen_open()
            && let Some(slot) = sunrise_client::keybinds::VanillaMappingSlot::by_default_key(key)
            && Self::tick_mapping(slot.definition().0)
        {
            self.client.vanilla_mappings.click(slot);
        }
        Ok(())
    }
}
