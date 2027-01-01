use super::*;

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    pub static ROCKET_IMPACT_PREPARES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl crate::game::ServerGame<'_> {
    /// Let listeners inspect and remove the live rocket, preserving its identity
    /// across the detached tick. Refuse a stale hit after writes.
    pub(in crate::game::server_side) fn rocket_impact(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        r: Rocket,
        (pos, vel): (&mut Vec3, &mut Vec3),
        hit: ProjectileHit,
    ) -> Option<(Rocket, bool)> {
        if matches!(hit, ProjectileHit::None) || !self.native_hears_impacts() {
            return Some((r, false));
        }
        #[cfg(any(test, feature = "test-support"))]
        ROCKET_IMPACT_PREPARES.with(|count| count.set(count.get() + 1));
        let id = lp.common.lv.store.base(key)?.id.get();
        let (position, velocity) = (*pos, *vel);
        let owner = self.rocket_owner(&r);
        let target = self.native_impact_target(lp, hit);
        // The body stays in its column during the hook: publish the advanced state for the listeners.
        if !self.store_rocket_back(lp, key, id, r, (position, velocity)) {
            return None;
        }
        let canceled =
            self.native_separate_projectile_impact(lp, id, "minecraft:firework_rocket", owner, hit);
        if lp
            .common
            .lv
            .store
            .base(key)
            .is_none_or(|base| base.is_removed())
        {
            lp.common.lv.bodies.rockets.remove(key);
            return None;
        }
        if lp
            .common
            .lv
            .persist
            .contains_removal(&super::super::commands::Target::Rocket(id))
        {
            self.discard_rocket(lp, key);
            return None;
        }
        self.sync_rocket_slots(lp, key);
        let r = lp.common.lv.bodies.rockets.remove(key)?;
        let base = lp.common.lv.store.base(key)?;
        (*pos, *vel) = (base.position(), base.velocity);
        let changed =
            *pos != position || *vel != velocity || target != self.native_impact_target(lp, hit);
        Some((r, canceled || changed))
    }
}
