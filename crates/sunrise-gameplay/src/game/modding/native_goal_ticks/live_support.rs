//! Reads that combine a lent mob with authoritative game state.
use super::{GoalCx, Resolved};
use mod_api::EntityRef;
use sunrise_sim::mobs::MobRead;

impl GoalCx<'_, '_> {
    pub(super) fn r_entity_on_block(&self, entity: EntityRef) -> Option<[i32; 3]> {
        let (mob, base) = match self.resolve(entity)? {
            Resolved::Own if !self.own().is_removed() => (&*self.m, &*self.base),
            Resolved::Live(read) if !read.is_removed() => (read.mob, read.base),
            _ => return None,
        };
        Some(self.w.goal_host?.mob_on_block(mob, base))
    }

    pub(super) fn r_entity_entities_team_damage_allowed(
        &self,
        entity: EntityRef,
        source: EntityRef,
    ) -> Option<bool> {
        let mob = |handle| -> Option<Option<MobRead<'_>>> {
            match self.resolve(handle) {
                Some(Resolved::Own) if !self.own().is_removed() => Some(Some(self.own())),
                Some(Resolved::Live(read)) if !read.is_removed() => Some(Some(read)),
                Some(
                    Resolved::Seen(_) | Resolved::Own | Resolved::Live(..) | Resolved::Unavailable,
                ) => None,
                _ if self.is_game_entity(handle) => Some(None),
                _ => None,
            }
        };
        self.w.goal_host?.entities_team_damage_allowed(
            entity,
            mob(entity)?,
            source,
            mob(source)?,
            self.own(),
            self.w,
        )
    }
}
