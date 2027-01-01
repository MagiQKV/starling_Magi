//! After `entity_mount` lets a player board a cushion, the game finds the cushion again by id: one
//! a listener removed does not seat the player, and the click is spent.
use crate::game::server_side::hook_meddler_tests::with_meddler;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_gameplay_common::game::InteractTarget;
use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;
use sunrise_sim::entities::Cushion;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    entity_store::FamilyBody,
};

#[test]
#[ignore = "daily"]
fn a_cushion_the_listener_removed_does_not_seat_the_player() {
    with_meddler(
        |host| {
            assert!(
                host.commands()
                    .run_command("kill @e[type=minecraft:cushion]")
            );
        },
        |game, gate| {
            game.with_turn(|game, lp| {
                let at = Vec3::new(2.5, 100.0, 2.5);
                let cushion = Cushion {
                    attachment_lifetime: Default::default(),
                    pos: [2, 100, 2],
                    yaw: 0.0,
                    color: 0,
                    check_interval: 0,
                    custom_name: None,
                };
                let (lo, hi) = cushion.bounds_at(at);
                let bounds = Aabb::new(
                    Vec3::new(lo[0], lo[1], lo[2]),
                    Vec3::new(hi[0], hi[1], hi[2]),
                );
                let kind = mod_api::__private::entity_types::CUSHION;
                let base = EntityBase::new(
                    mod_api::EntityId::new(953).unwrap(),
                    kind,
                    [0, 0, 0, 953],
                    at,
                    DEFAULT_MAX_AIR,
                );
                sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
                    game,
                    lp,
                    base,
                    ColdBase::new(),
                    bounds,
                    FamilyBody::for_kind(kind),
                    &[],
                    true,
                    |bodies, key| {
                        bodies.cushions.insert(key, cushion);
                    },
                )
                .unwrap();
                gate.arm();
                let click = InteractTarget {
                    id: 953,
                    location: [0.0; 3],
                };
                assert!(game.interact_cushion(lp, Some(click)), "the click is spent");
                assert!(gate.fired());
                assert!(lp.common.lv.bodies.cushions.iter().len() == 0);
                assert_eq!(game.side_player_vehicle(lp), None);
            });
        },
    );
}
