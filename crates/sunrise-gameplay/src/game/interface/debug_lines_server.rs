use crate::game::ServerGame;
use sunrise_gameplay_common::game::debug_lines::{
    ServerDebug, debug_entity_count, debug_entity_sections,
};
use sunrise_world::heightmap::HeightmapType;

impl ServerGame<'_> {
    /// The server thread's half of the debug entries, in the level of
    /// `dim` while it is in place: the server chunk's heightmaps, the local
    /// difficulty, the last spawn state and the chunk source's counts.
    pub(in crate::game) fn server_debug_lines(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        feet: [i32; 3],
    ) -> ServerDebug {
        let [x, y, z] = feet;
        let key = (x >> 4, z >> 4);
        let loaded = lp.common.lv.world.chunks.contains_key(&key);
        let inside = y >= lp.common.lv.world.bottom_y() && y < lp.common.lv.world.top_y();
        let heights = loaded.then(|| {
            [
                HeightmapType::WorldSurface,
                HeightmapType::OceanFloor,
                HeightmapType::MotionBlocking,
                HeightmapType::MotionBlockingNoLeaves,
            ]
            .map(|kind| self.common.column_height(&lp.common, kind, x, z))
        });
        let difficulty = (loaded && inside).then(|| {
            let at = [f64::from(x), f64::from(y), f64::from(z)];
            self.common.local_difficulty(&lp.common, at).effective
        });
        let spawn_counts = lp.lv.spawn_counts;
        // ServerLevel.gatherChunkSourceStats: the chunk map's size, then
        // PersistentEntitySectionManager's known and visible entities, its
        // sections, the chunks it loaded and sees, and its two queues
        // (Sunrise loads a chunk's entities with it: both stay empty).
        let (entities, loaded) = (
            debug_entity_count(lp.common.lv.store.view()),
            lp.common.lv.world.chunks.len(),
        );
        let chunks = Some((
            loaded,
            entities,
            debug_entity_sections(lp.common.lv.store.view()),
        ));
        ServerDebug {
            heights,
            difficulty,
            spawn_counts,
            chunks,
        }
    }
}
