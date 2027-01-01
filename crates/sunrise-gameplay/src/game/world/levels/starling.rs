//! Starling's part of levels.rs, out of Sunrise's file (tools/starling/move_out.py): what Starling
//! adds there lives here, so a sync with Sunrise meets only the `mod` line.
#![allow(clippy::wildcard_imports)]

#[allow(unused_imports)]
use super::*;

impl Levels {
    /// Starling: the save folders of the levels not in place, to wait for their writes.
    pub(in crate::game) fn parked_saves(&self) -> Vec<std::sync::Arc<sunrise_sim::save::SaveDir>> {
        (self.iter_home())
            .map(|(_, p)| p.server.save.clone())
            .collect()
    }
}

impl crate::game::ServerGame<'_> {
    /// Far terrain for a client in `dim`: the level in place may be another
    /// one, the server ticking its levels in turn.
    pub(in crate::game) fn lod_source_in(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        dim: Dim,
    ) -> Option<Arc<dyn sunrise_level::chunk_streamer::LodSource>> {
        if dim == lp.common.lv.dim() {
            return Some(lp.lv.streaming.lod_source());
        }
        let parked = self.server.levels.0.home(dim)?;
        Some(parked.server.streaming.lod_source())
    }
}
