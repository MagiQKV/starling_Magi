#![cfg(test)]
#[cfg(test)]
pub(crate) mod teleport_player_tests {
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::native_entity_refs::tests::with_game;
    use sunrise_sim::motion::PlayerMotion;

    #[test]
    #[ignore = "daily"]
    fn command_moves_velocity_per_axis_and_keeps_fall_distance() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
                sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(
                    game, lp, 1, 99,
                );
                let player = lp.common.pl.player.as_mut().unwrap();
                player.position = Vec3::new(0.0, 64.0, 0.0);
                player.velocity = Vec3::new(1.0, -2.0, 3.0);
                player.fall_distance = 7.0;
                game.ui.registries.permission = 4;
                // An absolute teleport zeroes every axis and stands the player
                // on the ground, keeping the fall distance (performTeleport).
                assert!(game.run_command(lp, "tp 10 70 10"));
                let player = lp.common.pl.player.as_ref().unwrap();
                assert_eq!(player.position, Vec3::new(10.5, 70.0, 10.5));
                assert_eq!(player.velocity, Vec3::ZERO);
                assert!(player.ground.on_ground);
                assert_eq!(player.fall_distance, 7.0);
                assert!(player.teleported);
                assert_eq!(player.teleported_delta, [false; 3]);
                // A fall-flying player keeps the velocity of a relative axis
                // (calculateAbsolute's DELTA flags) and is not stood on the
                // ground; an absolute axis still loses its velocity.
                let player = lp.common.pl.player.as_mut().unwrap();
                player.velocity = Vec3::new(1.0, -3.0, 2.0);
                player.fall_flying = true;
                player.ground.on_ground = false;
                assert!(game.run_command(lp, "tp ~ 70 ~"));
                let player = lp.common.pl.player.as_ref().unwrap();
                assert_eq!(player.position, Vec3::new(10.5, 70.0, 10.5));
                assert_eq!(player.velocity, Vec3::new(1.0, 0.0, 2.0));
                assert_eq!(player.teleported_delta, [true, false, true]);
                assert!(!player.ground.on_ground);
                let player = lp.common.pl.player.as_mut().unwrap();
                player.velocity = Vec3::new(1.0, -3.0, 2.0);
                assert!(game.run_command(lp, "tp 12 ~ 12"));
                let player = lp.common.pl.player.as_ref().unwrap();
                assert_eq!(player.position, Vec3::new(12.5, 70.0, 12.5));
                assert_eq!(player.velocity, Vec3::new(0.0, -3.0, 0.0));
                // Without fall flying a relative Y axis loses its velocity too
                // (performTeleport zeroes it and sets onGround).
                lp.common.pl.player.as_mut().unwrap().fall_flying = false;
                assert!(game.run_command(lp, "tp ~ ~ ~"));
                let player = lp.common.pl.player.as_ref().unwrap();
                assert_eq!(player.velocity.y, 0.0);
                assert!(player.ground.on_ground);
                assert_eq!(player.fall_distance, 7.0);
            });
        });
    }
}

#[cfg(test)]
pub(crate) mod fake_travel_tests {}

#[cfg(test)]
pub(crate) mod teleport_rider_tests {
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::server_side::ServerTurn;
    use sunrise_gameplay_common::game::commands_common::Target;
    use sunrise_sim::mobs::Mob;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
        occupant::ServerOccupant,
    };

    fn entity_key(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
        lp.common
            .lv
            .store
            .by_id(mod_api::EntityId::new(id)?)?
            .entity_key()
    }

    fn base_at(lp: &ServerTurn, id: u32) -> &EntityBase {
        lp.common
            .lv
            .store
            .base(entity_key(lp, id).unwrap())
            .unwrap()
    }

    fn mount_of(lp: &ServerTurn, id: u32) -> Option<ServerOccupant> {
        lp.common
            .lv
            .store
            .riding()
            .vehicle_of(ServerOccupant::Entity(entity_key(lp, id).unwrap()))
    }

    fn base(id: u32, mob: &Mob, at: Vec3, yaw: f32) -> EntityBase {
        let mut base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        base.yaw = yaw;
        base
    }

    #[test]
    #[ignore = "daily"]
    fn a_vehicle_carries_its_riders_and_a_rider_leaves_its_vehicle() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let horse = game.res.mob_types().get("minecraft:horse").unwrap().clone();
                let villager = game
                    .res
                    .mob_types()
                    .get("minecraft:villager")
                    .unwrap()
                    .clone();
                // A villager riding a horse, 30 degrees off it.
                let vehicle = Mob::new(horse, 0.0);
                let vehicle_base = base(42, &vehicle, Vec3::new(3.0, 64.0, 5.0), 0.0);
                game.admit_new_mob(lp, vehicle_base, ColdBase::new(), vehicle);
                let rider = Mob::new(villager, 30.0);
                let rider_base = base(43, &rider, Vec3::new(3.0, 64.5, 5.0), 30.0);
                game.admit_new_mob(lp, rider_base, ColdBase::new(), rider);
                assert!(game.start_riding_target(lp, Target::Mob(43), Target::Mob(42), true));
                // Entity.teleportPassengers: the rider keeps its offset from the vehicle and turns by what the vehicle turned.
                game.teleport_to_in_level(
                    lp,
                    Target::Mob(42),
                    [10.0, 70.0, -4.0],
                    Some([90.0, 0.0]),
                    [false; 3],
                    true,
                );
                assert_eq!(base_at(lp, 42).position(), Vec3::new(10.0, 70.0, -4.0));
                assert_eq!(base_at(lp, 43).position(), Vec3::new(10.0, 70.5, -4.0));
                assert_eq!(
                    base_at(lp, 43).yaw,
                    120.0,
                    "the rider keeps its angle to the vehicle"
                );
                assert_eq!(
                    mount_of(lp, 43),
                    entity_key(lp, 42).map(ServerOccupant::Entity),
                    "a teleported vehicle keeps its riders"
                );
                // A relative yaw (`~90`) is the same turn: the transition carries the 90-degree delta and the rider adds it.
                game.teleport_to_in_level(
                    lp,
                    Target::Mob(42),
                    [10.0, 70.0, -4.0],
                    Some([180.0, 0.0]),
                    [false; 3],
                    true,
                );
                assert_eq!(
                    base_at(lp, 43).yaw,
                    210.0,
                    "the rider turns by the vehicle's turn"
                );
                // `facing` keeps the transition's rotation: the vehicle looks, the rider does not turn.
                game.teleport_to_in_level(
                    lp,
                    Target::Mob(42),
                    [10.0, 70.0, -4.0],
                    Some([0.0, 0.0]),
                    [false; 3],
                    false,
                );
                assert_eq!(
                    base_at(lp, 43).yaw,
                    210.0,
                    "a vehicle turned by `facing` leaves its rider"
                );
                // Entity.teleport's stopRiding(): a target that is itself a passenger leaves its vehicle.
                game.teleport_to_in_level(
                    lp,
                    Target::Mob(43),
                    [0.0, 64.0, 0.0],
                    None,
                    [false; 3],
                    false,
                );
                assert_eq!(mount_of(lp, 43), None, "the teleported rider dismounted");
                assert_eq!(base_at(lp, 43).position(), Vec3::new(0.0, 64.0, 0.0));
                // #9335 (2): a rider keeps its angle to the vehicle through an absolute turn, and a relative turn adds the delta.
                let horse2 = game.res.mob_types().get("minecraft:horse").unwrap().clone();
                let villager2 = game
                    .res
                    .mob_types()
                    .get("minecraft:villager")
                    .unwrap()
                    .clone();
                let vehicle2 = Mob::new(horse2, 0.0);
                let vehicle2_base = base(50, &vehicle2, Vec3::new(10.0, 64.0, 10.0), 0.0);
                game.admit_new_mob(lp, vehicle2_base, ColdBase::new(), vehicle2);
                let rider2 = Mob::new(villager2, 30.0);
                let rider2_base = base(51, &rider2, Vec3::new(10.0, 64.5, 10.0), 30.0);
                game.admit_new_mob(lp, rider2_base, ColdBase::new(), rider2);
                assert!(game.start_riding_target(lp, Target::Mob(51), Target::Mob(50), true));
                // Absolute turn: vehicle 0 -> 40, rider keeps its 30-degree offset.
                game.teleport_to_in_level(
                    lp,
                    Target::Mob(50),
                    [10.0, 64.0, 10.0],
                    Some([40.0, 0.0]),
                    [false; 3],
                    true,
                );
                assert_eq!(
                    base_at(lp, 51).yaw,
                    70.0,
                    "absolute turn keeps the rider's angle to the vehicle"
                );
                // Relative turn (~10 on the vehicle): the rider adds the 10-degree delta (70 -> 80).
                game.teleport_to_in_level(
                    lp,
                    Target::Mob(50),
                    [10.0, 64.0, 10.0],
                    Some([50.0, 0.0]),
                    [false; 3],
                    true,
                );
                assert_eq!(
                    base_at(lp, 51).yaw,
                    80.0,
                    "relative turn shifts the rider by the delta"
                );
                // `facing` (turn_riders = false) leaves the rider's angle alone.
                game.teleport_to_in_level(
                    lp,
                    Target::Mob(50),
                    [10.0, 64.0, 10.0],
                    Some([0.0, 0.0]),
                    [false; 3],
                    false,
                );
                assert_eq!(
                    base_at(lp, 51).yaw,
                    80.0,
                    "a vehicle turned by `facing` leaves its rider"
                );
            });
        });
    }

    /// `Entity.teleportSameDimension` carries a nested vehicle tree immediately; the grandchildren do not wait for the next `position_riders` pass.
    #[test]
    #[ignore = "daily"]
    fn a_vehicle_carries_a_two_level_mob_stack_without_a_seating_tick() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                let root = Mob::new(kind.clone(), 0.0);
                let mut middle = Mob::new(kind.clone(), 30.0);
                let mut leaf = Mob::new(kind, 60.0);
                middle.extra.passenger = true;
                leaf.extra.passenger = true;
                let mut middle_base = base(61, &middle, Vec3::new(3.0, 65.0, 5.0), 30.0);
                middle_base.velocity = Vec3::new(0.125, -0.25, 0.375);
                middle_base.fall_distance = 3.5;
                let mut leaf_base = base(62, &leaf, Vec3::new(3.0, 66.0, 5.0), 60.0);
                leaf_base.velocity = Vec3::new(-0.5, 0.75, -0.25);
                leaf_base.fall_distance = 7.25;
                let root_base = base(60, &root, Vec3::new(3.0, 64.0, 5.0), 0.0);
                game.admit_new_mob(lp, root_base, ColdBase::new(), root);
                game.admit_new_mob(lp, middle_base, ColdBase::new(), middle);
                game.admit_new_mob(lp, leaf_base, ColdBase::new(), leaf);
                assert!(game.start_riding_target(lp, Target::Mob(61), Target::Mob(60), true));
                assert!(game.start_riding_target(lp, Target::Mob(62), Target::Mob(61), true));

                game.teleport_to_in_level(
                    lp,
                    Target::Mob(60),
                    [10.0, 70.0, -4.0],
                    Some([90.0, 0.0]),
                    [false; 3],
                    true,
                );

                assert_eq!(base_at(lp, 61).position(), Vec3::new(10.0, 71.0, -4.0));
                assert_eq!(base_at(lp, 61).yaw, 120.0);
                assert_eq!(base_at(lp, 61).velocity, Vec3::ZERO);
                assert_eq!(base_at(lp, 61).fall_distance, 3.5);
                assert_eq!(
                    mount_of(lp, 61),
                    entity_key(lp, 60).map(ServerOccupant::Entity)
                );
                assert_eq!(base_at(lp, 62).position(), Vec3::new(10.0, 72.0, -4.0));
                assert_eq!(base_at(lp, 62).yaw, 150.0);
                assert_eq!(base_at(lp, 62).velocity, Vec3::ZERO);
                assert_eq!(base_at(lp, 62).fall_distance, 7.25);
                assert_eq!(
                    mount_of(lp, 62),
                    entity_key(lp, 61).map(ServerOccupant::Entity)
                );
            });
        });
    }
}
