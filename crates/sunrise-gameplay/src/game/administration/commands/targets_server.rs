use super::*;
pub(in crate::game::server_side) use crate::game::commands::targets::non_player_entity_id;
use sunrise_gameplay_common::game::entity::{
    DragonPartRef, EntityProjection, with_common_entity_projection,
};

/// Read-only lookup of a server entity target through [`EntityProjection`].
#[inline(always)]
pub(in crate::game) fn with_server_entity_projection<R>(
    game: &crate::game::ServerGame<'_>,
    target: Target,
    visit: impl FnOnce(&dyn EntityProjection) -> R,
) -> Option<R> {
    match target {
        Target::Guest(conn) => game.command_guest(conn).map(|g| visit(g)),
        Target::Other(id) => game
            .server
            .others
            .0
            .iter()
            .find(|o| o.id == id)
            .map(|o| visit(o)),
        Target::Hook(id) => game.fishing_hook_by_id(id).map(|(h, _)| visit(h)),
        Target::DragonPart(id) => game
            .resident_dragon_part(id)
            .map(|(d, i)| visit(&DragonPartRef::new(id, d, i))),
        other => with_common_entity_projection(&game.common, other, visit),
    }
}

impl crate::game::ServerGame<'_> {
    /// The level `t` is in (`Entity.level`): a server's players have their
    /// own, which need not be the one in place; everything else is in the
    /// level in place.
    pub fn target_level(&self, t: Target) -> Dim {
        let conn = match t {
            Target::Player => self.server.lan_acting,
            Target::Guest(conn) => Some(conn),
            _ => None,
        };
        conn.and_then(|c| self.command_guest(c))
            .map_or(self.common.dim, |g| Dim::from_id(&g.dimension))
    }
    pub fn target_position(&self, t: Target) -> Option<[f64; 3]> {
        match t {
            Target::Knot(id) => self.natural_knot(id).map(|fence| {
                let p = sunrise_sim::mobs::leash::knot_state(fence).position;
                [p.x, p.y, p.z]
            }),
            other => with_server_entity_projection(self, other, |entity| {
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
    use sunrise_gameplay_common::game::entity_memory::OffLevel;
    use sunrise_sim::mobs::Mob;

    #[test]
    fn mob_and_off_level_mob_projection_match_body() {
        let mut mob = Mob::new(
            301,
            sunrise_sim::mobs::sensor_scan_tests::kind(),
            Vec3::new(4.0, 64.0, -5.0),
            90.0,
        );
        mob.head_pitch = -12.0;
        assert_eq!(mob.projected_position(), mob.core.position);
        assert_eq!(mob.projected_rotation(), Some([mob.yaw, mob.head_pitch]));
        assert_eq!(mob.projected_bounds(), Some(mob.bounds()));

        let expected_bounds = mob.bounds();
        let off = OffLevel::Mob(mob);
        assert_eq!(off.projected_bounds(), Some(expected_bounds));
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
