//! Starling's part of world_ops_server.rs, out of Sunrise's file (tools/starling/move_out.py):
//! what Starling adds there lives here, so a sync with Sunrise meets only the `mod` line.
#![allow(clippy::wildcard_imports)]

#[allow(unused_imports)]
use super::*;
use std::time::Instant;

impl crate::game::ServerGame<'_> {
    /// Starling: the game left the screen on a phone (`ClientGame::save_for_background`), on the
    /// integrated server's thread between two ticks: the autosave's save, nothing waiting for the
    /// files, and the log says when they are written.
    pub(in crate::game) fn save_for_background_here(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let started = Instant::now();
        match self.save_game_with(lp, false) {
            Ok(()) => {
                let mut saves = self.server.levels.0.parked_saves();
                saves.push(lp.lv.save.clone());
                log_when_written(saves, started);
            }
            Err(e) => log::warn!("Sunrise: failed to save the world: {e}"),
        }
    }
}

/// Starling: says in the log when a background save's files are written, from a thread of its own.
fn log_when_written(saves: Vec<std::sync::Arc<sunrise_sim::save::SaveDir>>, started: Instant) {
    let waiter = std::thread::Builder::new()
        .name("Save waiter".into())
        .spawn(move || {
            let written = saves.iter().try_for_each(|save| save.flush());
            sunrise_sim::save::later::flush();
            match written {
                Ok(()) => log::info!(
                    "Sunrise: the world is saved ({:.2} s)",
                    started.elapsed().as_secs_f32()
                ),
                Err(e) => log::warn!("Sunrise: failed to save the world: {e}"),
            }
            sunrise_level::logging::flush();
        });
    if let Err(e) = waiter {
        log::warn!("Sunrise: could not wait for the save: {e}");
    }
}
