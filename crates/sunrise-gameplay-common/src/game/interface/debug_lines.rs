//! The F3 overlay's text entries (26.3 `DebugEntry*`): what each enabled
//! entry of `debug-profile.json` reports to the `DebugScreenDisplayer`, in
//! `DebugScreenEntryList.rebuildCurrentList`'s order (by identifier). The
//! entries that read the server's level ask the integrated server for their
//! lines (`ServerDebug`); on another server they show what vanilla shows
//! there, nothing or `??`.
use sunrise_sim::store::{column::OccupantKey, entity_store::StoreView};

/// `DebugEntryLookingAt.RANGE`.
pub const LOOKING_AT_RANGE: f64 = 20.0;

/// The entries whose lines come from the server thread.
pub const SERVER_ENTRIES: [&str; 4] = [
    "chunk_source_stats",
    "entity_spawn_counts",
    "heightmap",
    "local_difficulty",
];

/// What the server thread reports for the window's player
/// (`DebugScreenOverlay.getServerChunk` and its `ServerLevel`).
#[derive(Clone, Copy, Debug, Default)]
pub struct ServerDebug {
    /// The server chunk's heightmaps at the feet (`keepAfterWorldgen`).
    pub heights: Option<[i32; 4]>,
    pub difficulty: Option<f32>,
    pub spawn_counts: Option<(i32, [i32; 8])>,
    pub chunks: Option<(usize, usize, usize)>,
}

/// `Level.getEntityCount`: the live entities in `view`.
pub fn debug_entity_count<O: OccupantKey>(view: StoreView<'_, O>) -> usize {
    view.live_count()
}

/// The sections holding a live entity (`EntitySectionStorage.count`).
pub fn debug_entity_sections<O: OccupantKey>(view: StoreView<'_, O>) -> usize {
    let sections: sunrise_core::fast_hash::FxHashSet<[i32; 3]> = view // LOOKUP
        .iter_live_bases()
        .map(|(_, base)| {
            let p = base.position();
            [p.x, p.y, p.z].map(|v| (v.floor() as i32) >> 4)
        })
        .collect();
    sections.len()
}
