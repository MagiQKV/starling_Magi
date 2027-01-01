#[cfg(test)]
#[cfg(test)]
use super::*;

#[cfg(any(test, feature = "test-support"))]
pub mod tests {
    use sunrise_core::geometry::Vec3;
    use sunrise_sim::mobs::{Damage, Mob, MobSyncedWork};
    use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
    use sunrise_sim::store::cold::ColdBase;
    use sunrise_sim::store::key::EntityKey;

    /// A dead sheep whose table always drops mutton, so the ordering against the drop list needs no lucky roll.
    pub fn sheep(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        damage: Damage,
    ) -> EntityKey {
        let kind = game.res.mob_types().get("minecraft:sheep").unwrap().clone();
        let mut mob = Mob::new(kind, 0.0);
        mob.last_damage = Some((damage, 0));
        let mut synced = MobSyncedWork::for_mob(&mob, None);
        synced.set_health(0.0);
        let id = game.take_entity_id();
        let base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            Vec3::new(0.5, 64.0, 0.5),
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob_with_synced(lp, base, ColdBase::new(), mob, &synced)
    }
}
