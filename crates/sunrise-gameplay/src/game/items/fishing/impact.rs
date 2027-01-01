//! The flying bobber's cancellable impact, before vanilla's deflection decision.
use super::*;
use sunrise_gameplay_common::game::transactions::entities::EntityRemovalGameExt as _;
use sunrise_sim::{mobs::Who, projectiles::Hit};

impl crate::game::ServerGame<'_> {
    /// Expose the actual cast hook to the listener, then resume only that same
    /// cast. Cancellation skips hooking and redirection, never Entity.move.
    pub(in crate::game::server_side) fn fishing_impact(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        id: u32,
        h: Hook,
        (pos, vel): (&mut Vec3, &mut Vec3),
        hit: Hit,
    ) -> Option<(Hook, bool)> {
        if matches!(hit, Hit::None) || !self.native_hears_impacts() {
            return Some((h, false));
        }
        let (position, velocity) = (*pos, *vel);
        let target = self.native_impact_target(lp, hit);
        self.sync_hook_pose(
            lp,
            key,
            position,
            velocity,
            (h.yaw, h.pitch),
            h.ground.on_ground,
            h.fall_distance,
        );
        lp.common.lv.bodies.hooks.insert(key, h);
        let canceled = self.native_separate_projectile_impact(
            lp,
            id,
            "minecraft:fishing_bobber",
            Some(Who::Player),
            hit,
        );
        let base = lp.common.lv.store.base(key).filter(|b| b.id.get() == id)?;
        let (now_position, now_velocity) = (base.position(), base.velocity);
        let h = lp.common.lv.bodies.hooks.remove(key)?;
        let target_removed = Target::Hook(id);
        if self.removal_pending(lp, &target_removed)
            || sunrise_gameplay_common::game::resident_memory::is_removal_pending(
                &lp.common.lv.store,
                &lp.common.lv.persist,
                &target_removed,
            )
        {
            // The deferred removal made the handle stale: drop the body and clear the owner's line.
            return None;
        }
        *pos = now_position;
        *vel = now_velocity;
        let changed = now_position != position
            || now_velocity != velocity
            || h.state != State::Flying
            || target != self.native_impact_target(lp, hit);
        Some((h, canceled || changed))
    }
}
