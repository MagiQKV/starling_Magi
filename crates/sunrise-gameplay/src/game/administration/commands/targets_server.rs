use super::*;
use sunrise_gameplay_common::game::entity::{
    DragonPartRef, EntityProjection, ProjectedBody, with_common_entity_projection,
};

/// Read-only lookup of a server entity target through [`EntityProjection`].
#[inline(always)]
pub(in crate::game) fn with_server_entity_projection<R>(
    lp: &crate::game::server_side::ServerTurn,
    game: &crate::game::ServerGame<'_>,
    target: Target,
    visit: impl FnOnce(&dyn EntityProjection) -> R,
) -> Option<R> {
    match target {
        Target::Guest(conn) => game.command_guest_read(lp, conn).map(|g| visit(&g)),
        Target::Other(id) => entity_key_of(&lp.common.lv.store, id)
            .and_then(|key| lp.common.lv.bodies.others.get(key))
            .map(|o| visit(o)),
        Target::Hook(id) => game.fishing_hook_by_id(lp, id).and_then(|(key, h, _)| {
            let base = lp.common.lv.store.base(key)?;
            Some(visit(&ProjectedBody::new(h, base)))
        }),
        Target::DragonPart(id) => game
            .resident_dragon_part(lp, id)
            .map(|(d, i)| visit(&DragonPartRef::new(id, d, i))),
        other => with_common_entity_projection(&lp.common, &game.common, other, visit),
    }
}

impl crate::game::ServerGame<'_> {
    /// The level `t` is in (`Entity.level`): a server's players have their
    /// own, which need not be the one in place; everything else is in the
    /// level in place.
    pub fn target_level(&self, lp: &crate::game::server_side::ServerTurn, t: Target) -> Dim {
        let conn = match t {
            Target::Player => self.server.players.actor_conn(),
            Target::Guest(conn) => Some(conn),
            _ => None,
        };
        conn.and_then(|c| self.command_guest(c))
            .map_or(lp.common.lv.dim(), |g| Dim::named(&g.dimension))
    }
    pub fn target_position(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        t: Target,
    ) -> Option<[f64; 3]> {
        match t {
            Target::Knot(id) => self.natural_knot(lp, id).map(|fence| {
                let p = sunrise_sim::mobs::leash::knot_state(fence).position;
                [p.x, p.y, p.z]
            }),
            other => with_server_entity_projection(lp, self, other, |entity| {
                let p = entity.projected_position();
                [p.x, p.y, p.z]
            }),
        }
    }
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::dragon_common::DragonCommonGameExt1 as _;

#[cfg(test)]
mod projection_tests {
    use super::*;
    use sunrise_core::geometry::Vec3;
    use sunrise_sim::mobs::{Mob, MobRead, MobSyncedWork};
    use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};

    #[test]
    fn mob_projection_matches_body() {
        let kind = sunrise_sim::mobs::sensor_scan_tests::kind();
        let position = Vec3::new(4.0, 64.0, -5.0);
        let id = mod_api::EntityId::new(301).unwrap();
        let mut base = EntityBase::new(id, kind.type_key, [0; 4], position, DEFAULT_MAX_AIR);
        let mob = Mob::new(kind, 90.0);
        base.pitch = -12.0;
        let synced = MobSyncedWork::for_mob(&mob, None);
        let projected = MobRead {
            mob: &mob,
            base: &base,
            synced: synced.read(),
        };
        assert_eq!(projected.projected_position(), position);
        assert_eq!(projected.projected_rotation(), Some([base.yaw, base.pitch]));
        assert_eq!(projected.projected_bounds(), Some(mob.bounds(&base)));
    }

    #[test]
    #[ignore = "daily"]
    fn player_motion_projection_matches_body() {
        let root = crate::game::native_entity_refs::tests::fixture_root();
        let assets = sunrise_level::assets::Assets::load(&root).unwrap();
        let resources = sunrise_sim::motion::MotionResources::load(&root, &assets).unwrap();
        let mut player =
            sunrise_sim::motion::PlayerMotion::new(&resources, Vec3::new(1.0, 64.0, 2.0));
        player.yaw = 75.0;
        player.pitch = -10.0;
        assert_eq!(player.projected_position(), player.position);
        assert_eq!(
            player.projected_rotation(),
            Some([player.yaw, player.pitch])
        );
        assert_eq!(player.projected_bounds(), Some(player.bounds()));
    }
}
