use sunrise_level::containers::{BlockEntity, Crafter};

impl crate::game::CommonGame<'_> {
    pub fn crafter_open(&self, lp: &crate::game::CommonTurn) -> bool {
        matches!(self.container_kind(lp), Some(BlockEntity::Crafter(_)))
    }
    pub fn crafter_at<'a>(
        &self,
        lp: &'a crate::game::CommonTurn,
        pos: (i32, i32, i32),
    ) -> Option<&'a Crafter> {
        match lp.lv.world.block_entities.get(&pos)? {
            BlockEntity::Crafter(c) => Some(c),
            _ => None,
        }
    }
}
