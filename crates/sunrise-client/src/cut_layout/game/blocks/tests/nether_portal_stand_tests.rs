//! Armor stands in a nether portal and the pause screen in one:
//! `Entity.handlePortal` carries a stand through like any other living entity
//! (`ArmorStand.getDefaultDimensions`; a marker's 0 by 0 box and a `NoGravity`
//! stand's `noPhysics` enter nothing), and `LocalPlayer.handlePortalTransitionEffect`
//! closes only the screens whose `Screen.isAllowedInPortal` is false.

use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::game_tests::tests::server_game;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_sim::entities::ArmorStand;
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::nether_portal::ENTITY_DELAY;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};

fn stand_base(id: u32, at: Vec3) -> EntityBase {
    EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        mod_api::__private::entity_types::ARMOR_STAND,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    )
}

/// `ArmorStand`'s portal: stone at `y`, nether portal blocks at `y + 1` and
/// `y + 2` in the column of `(x, z)`.
pub(crate) fn put_portal(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    x: i32,
    z: i32,
) {
    let registry = game.pack.assets.registry;
    let stone = registry.default_state("minecraft:stone").unwrap();
    let portal = registry.default_state("minecraft:nether_portal").unwrap();
    lp.common.lv.world.set(x, 63, z, stone).unwrap();
    lp.common.lv.world.set(x, 64, z, portal).unwrap();
    lp.common.lv.world.set(x, 65, z, portal).unwrap();
}

#[test]
#[ignore = "daily"]
fn armor_stands_in_a_nether_portal_go_through_and_cool_down() {
    let mut resources = None;
    let mut fixture = server_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(8.5, 65.0, 8.5)));
        lp.common.load_ticking_neighbourhood(0, 0);
        // A stand standing in the portal at (4, 64..65, 4); a marker whose 0 by 0
        // box sweeps no block in the one at (8, 64..65, 8); and a `NoGravity` stand
        // (`ArmorStand.hasPhysics` false, so `Entity.isAffectedByBlocks` skips its
        // sweep) in the one at (12, 64..65, 12).
        put_portal(game, lp, 4, 4);
        put_portal(game, lp, 8, 8);
        put_portal(game, lp, 12, 12);
        let at = Vec3::new(4.5, 64.0, 4.5);
        game.admit_new_armor_stand(
            lp,
            stand_base(1, at),
            ColdBase::new(),
            ArmorStand::new(at, 0.0),
        );
        let at = Vec3::new(8.5, 64.0, 8.5);
        let mut marker = ArmorStand::new(at, 0.0);
        marker.marker = true;
        game.admit_new_armor_stand(lp, stand_base(2, at), ColdBase::new(), marker);
        let at = Vec3::new(12.5, 64.0, 12.5);
        let mut floating = ArmorStand::new(at, 0.0);
        floating.no_gravity = true;
        game.admit_new_armor_stand(lp, stand_base(3, at), ColdBase::new(), floating);
        game.update_chunk_tickets(lp);
        assert!(
            game.entity_ticking_area(lp)(4, 4),
            "chunk (0, 0) ticks entities"
        );
        // `Entity.handlePortal` runs at the start of the entity's tick, the sweep
        // of the blocks it moved through at the end of the last one.
        for _ in 0..3 {
            game.handle_entity_portals(lp);
            game.find_entity_portals(lp);
        }
        assert_eq!(
            lp.common
                .lv
                .bodies
                .armor_stands
                .iter()
                .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
                .collect::<Vec<_>>(),
            vec![2, 3],
            "the stand in the portal crossed, the marker and the NoGravity stand did not"
        );
        assert_eq!(
            game.server.portals.pending.len(),
            1,
            "the stand waits for its exit to load"
        );
        // `Entity.setPortalCooldown` gives it `getDimensionChangingDelay`.
        assert_eq!(
            game.server.portals.carried_cooldown.get(&1),
            Some(&ENTITY_DELAY)
        );
    });
}
