use mod_api::EntityId;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_sim::mobs::{Mob, path::Path};
use sunrise_sim::store::{
    base::{BaseFlags, DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    occupant::ServerOccupant,
};

fn set_velocity(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    key: sunrise_sim::store::key::EntityKey,
    velocity: Vec3,
) {
    let id = lp.common.lv.store.base(key).unwrap().id.get();
    let entity = game.entity(lp, id).unwrap();
    let _ = entity.set_delta_movement(
        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
        [velocity.x, velocity.y, velocity.z],
    );
}

#[test]
#[ignore = "daily"]
fn command_stops_navigation_and_dismounts() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let mut mob = Mob::new(kind, 0.0);
            let mut base = EntityBase::new(
                EntityId::new(12).unwrap(),
                mob.kind.type_key,
                [0, 0, 0, 12],
                Vec3::new(0.0, 64.0, 0.0),
                DEFAULT_MAX_AIR,
            );
            base.velocity = Vec3::new(1.0, -2.0, 3.0);
            mob.ai.nav.path = Some(Path {
                nodes: Vec::new(),
                next: 0,
                target: [1, 64, 1],
                dist_to_target: 0.0,
                reached: true,
            });
            mob.extra.passenger = true;
            base.fall_distance = 7.0;
            let zombie = game.admit_new_mob(lp, base, ColdBase::new(), mob);
            let kind = game
                .res
                .mob_types()
                .get("minecraft:skeleton")
                .unwrap()
                .clone();
            let skeleton = Mob::new(kind, 0.0);
            let skeleton_base = EntityBase::new(
                EntityId::new(42).unwrap(),
                skeleton.kind.type_key,
                [0, 0, 0, 42],
                Vec3::new(0.0, 64.0, 0.0),
                DEFAULT_MAX_AIR,
            );
            let vehicle = game.admit_new_mob(lp, skeleton_base, ColdBase::new(), skeleton);
            assert!(game.start_riding_target(lp, Target::Mob(12), Target::Mob(42), true));
            game.ui.registries.permission = 4;
            assert!(game.run_command(lp, "tp @e[type=minecraft:zombie] 10 70 10"));
            let mob = lp.common.lv.bodies.mobs.get(zombie).unwrap();
            let base = lp.common.lv.store.base(zombie).unwrap();
            assert_eq!(base.position(), Vec3::new(10.5, 70.0, 10.5));
            assert!(mob.ai.nav.path.is_none());
            assert!(
                lp.common
                    .lv
                    .store
                    .riding()
                    .vehicle_of(ServerOccupant::Entity(zombie))
                    .is_none()
            );
            assert!(!mob.extra.passenger);
            assert_eq!(base.fall_distance, 7.0);
            assert_eq!(base.velocity, Vec3::ZERO);
            assert!(base.flags.contains(BaseFlags::ON_GROUND));
            assert!(
                lp.common
                    .lv
                    .store
                    .riding()
                    .first_passenger(ServerOccupant::Entity(vehicle))
                    .is_none()
            );
            game.with_mob_synced(lp, zombie, |w| w.set_fall_flying(true));
            game.with_mob_turn(lp, zombie, |t| t.set_on_ground(false));
            set_velocity(game, lp, zombie, Vec3::new(1.0, -3.0, 2.0));
            assert!(game.run_command(lp, "tp @e[type=minecraft:zombie] ~ 70 ~"));
            assert_eq!(
                lp.common.lv.store.base(zombie).unwrap().velocity,
                Vec3::new(1.0, 0.0, 2.0)
            );
            assert!(
                !lp.common
                    .lv
                    .store
                    .base(zombie)
                    .unwrap()
                    .flags
                    .contains(BaseFlags::ON_GROUND)
            );
            set_velocity(game, lp, zombie, Vec3::new(1.0, -3.0, 2.0));
            assert!(game.run_command(lp, "tp @e[type=minecraft:zombie] 12 ~ 12"));
            assert_eq!(
                lp.common.lv.store.base(zombie).unwrap().velocity,
                Vec3::new(0.0, -3.0, 0.0)
            );
            game.with_mob_synced(lp, zombie, |w| w.set_fall_flying(false));
            assert!(game.run_command(lp, "tp @e[type=minecraft:zombie] ~ ~ ~"));
            assert_eq!(lp.common.lv.store.base(zombie).unwrap().velocity.y, 0.0);
            assert!(
                lp.common
                    .lv
                    .store
                    .base(zombie)
                    .unwrap()
                    .flags
                    .contains(BaseFlags::ON_GROUND)
            );
            assert!(game.run_command(
                lp,
                "tp @e[type=minecraft:zombie] -30000000.0 -20000000.0 -30000000.0"
            ));
            assert_eq!(
                lp.common.lv.store.base(zombie).unwrap().position(),
                Vec3::new(-30_000_000.0, -20_000_000.0, -30_000_000.0)
            );
            game.run_command(lp, "tp @e[type=minecraft:zombie] 30000000.0 70 0");
            assert_eq!(
                lp.common.lv.store.base(zombie).unwrap().position().x,
                -30_000_000.0
            );
        });
    });
}
