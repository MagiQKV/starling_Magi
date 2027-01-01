#![cfg(test)]
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt6 as _;

#[cfg(test)]
pub(crate) mod tests {
    use super::super::native_entity_refs::tests::{with_game, with_resident_game};
    use super::*;
    use mod_api::{EntityId, PathType, Pose};
    use sunrise_sim::mobs::Mob;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
    };

    fn entity_key(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<EntityKey> {
        lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
    }

    #[test]
    #[ignore = "daily"]
    fn pose_regression_dying_avatar_is_fixed() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let ty = game
                    .res
                    .mob_types()
                    .get("minecraft:mannequin")
                    .unwrap()
                    .clone();
                let mob = Mob::new(ty, 0.0);
                let base = EntityBase::new(
                    EntityId::new(55).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, 55],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, base, ColdBase::new(), mob);
                let living = game.living(lp, game.entity(lp, 55).unwrap()).unwrap();
                assert!(game.living_set_attribute_base(lp, living, "minecraft:scale", 2.0));
                assert_eq!(
                    living.dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Dying
                    ),
                    Some([f64::from(0.2_f32), f64::from(0.2_f32), f64::from(1.62_f32)])
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn pose_regression_sleeping_stand() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                game.admit_new_armor_stand(
                    lp,
                    stand_base(55),
                    ColdBase::new(),
                    sunrise_sim::entities::ArmorStand::new(Vec3::ZERO, 0.0),
                );
                let living = game.living(lp, game.entity(lp, 55).unwrap()).unwrap();
                assert_eq!(
                    living.dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Sleeping
                    ),
                    Some([f64::from(0.2_f32); 3])
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn pose_regression_dragon_dimensions() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let mut dragon = sunrise_gameplay_common::game::dragon_common::Dragon::new(
                    Vec3::ZERO,
                    0.0,
                    sunrise_level::random_source::fresh_entity_random(),
                );
                dragon.id = 55;
                game.admit_dragon(lp, dragon, None).unwrap();
                let living = game.living(lp, game.entity(lp, 55).unwrap()).unwrap();
                assert_eq!(
                    living.dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Standing
                    ),
                    Some([16.0, 8.0, f64::from(6.8_f32)])
                );
                // A saved attribute exercises the live map without the public
                // attribute writer, which deliberately refuses dragon writes.
                use sunrise_core::nbt::Tag;
                let dragon_key = entity_key(lp, 55).unwrap();
                lp.common
                    .lv
                    .bodies
                    .dragons
                    .get_mut(dragon_key)
                    .unwrap()
                    .live
                    .load(
                        Some(&Tag::List(vec![Tag::compound([
                            ("id", Tag::String("minecraft:scale".into())),
                            ("base", Tag::Double(2.0_f64.to_bits())),
                        ])])),
                        |_| true,
                    );
                assert_eq!(
                    living.dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Standing
                    ),
                    Some([32.0, 16.0, f64::from(13.6_f32)])
                );
                assert_eq!(
                    living.dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Sleeping
                    ),
                    Some([f64::from(0.2_f32); 3])
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn pose_regression_scaled_stand() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                game.admit_new_armor_stand(
                    lp,
                    stand_base(55),
                    ColdBase::new(),
                    sunrise_sim::entities::ArmorStand::new(Vec3::ZERO, 0.0),
                );
                let living = game.living(lp, game.entity(lp, 55).unwrap()).unwrap();
                assert!(game.living_set_attribute_base(lp, living, "minecraft:scale", 2.0));
                assert_eq!(
                    living.dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Standing
                    ),
                    Some([1.0, f64::from(3.95_f32), f64::from(3.555_f32)])
                );
                let stand = entity_key(lp, 55).unwrap();
                lp.common
                    .lv
                    .bodies
                    .armor_stands
                    .get_mut(stand)
                    .unwrap()
                    .small = true;
                assert_eq!(
                    living.dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Standing
                    ),
                    Some([0.5, f64::from(1.975_f32), f64::from(1.975_f32)])
                );
                let stand = entity_key(lp, 55).unwrap();
                lp.common
                    .lv
                    .bodies
                    .armor_stands
                    .get_mut(stand)
                    .unwrap()
                    .marker = true;
                assert_eq!(
                    living.dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Standing
                    ),
                    Some([0.0; 3])
                );
                assert_eq!(
                    living.dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Sleeping
                    ),
                    Some([f64::from(0.2_f32); 3])
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn pose_regression_scaled_digging_warden_is_fixed() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let ty = game
                    .res
                    .mob_types()
                    .get("minecraft:warden")
                    .unwrap()
                    .clone();
                let mut mob = Mob::new(ty, 0.0);
                let base = EntityBase::new(
                    EntityId::new(55).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, 55],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                sunrise_sim::mobs::sync::set_pose(
                    &mut mob,
                    &base,
                    sunrise_sim::mobs::sync::DIGGING,
                );
                mob.extra.model_scale = 2.0;
                game.admit_new_mob(lp, base, ColdBase::new(), mob);
                let living = game.living(lp, game.entity(lp, 55).unwrap()).unwrap();
                assert_eq!(
                    living.dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Standing
                    ),
                    Some([f64::from(0.9_f32), 1.0, f64::from(0.85_f32)])
                );
            });
        });
    }

    fn stand_base(id: u32) -> EntityBase {
        EntityBase::new(
            EntityId::new(id).unwrap(),
            mod_api::__private::resolved_entity_type_key("minecraft:armor_stand").unwrap(),
            [0, 0, 0, id as i32],
            Vec3::ZERO,
            DEFAULT_MAX_AIR,
        )
    }

    /// Lit empty chunks around the origin, a stone floor at y 63 over
    /// -8..8, and two zombies standing on it five blocks apart.
    pub(crate) fn floor_and_zombies(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ) {
        for (x, z) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
            let mut chunk = sunrise_level::chunk::Chunk::empty(x, z);
            chunk.lit = true;
            lp.common
                .lv
                .world
                .chunks
                .insert((x, z), std::sync::Arc::new(chunk));
        }
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in -8..8 {
            for z in -8..8 {
                lp.common.lv.world.set(x, 63, z, stone).unwrap();
            }
        }
        let zombie = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let mob = Mob::new(zombie.clone(), 0.0);
        let base = EntityBase::new(
            EntityId::new(12).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, 12],
            Vec3::new(0.5, 64.0, 0.5),
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(lp, base, ColdBase::new(), mob);
        let mob = Mob::new(zombie, 0.0);
        let base = EntityBase::new(
            EntityId::new(13).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, 13],
            Vec3::new(5.5, 64.0, 0.5),
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(lp, base, ColdBase::new(), mob);
    }

    #[test]
    #[ignore = "daily"]
    fn line_of_sight_follows_the_blocks_between() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                floor_and_zombies(game, lp);
                let a = game.living(lp, game.entity(lp, 12).unwrap()).unwrap();
                let b = game.entity(lp, 13).unwrap();
                assert_eq!(
                    a.has_line_of_sight(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        b
                    ),
                    Some(true)
                );
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                for y in 64..67 {
                    lp.common.lv.world.set(3, y, 0, stone).unwrap();
                }
                assert_eq!(
                    a.has_line_of_sight(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        b
                    ),
                    Some(false),
                    "a wall in between"
                );
                let gone = game.entity(lp, 13).unwrap();
                assert!(game.entity_discard(lp, gone));
                assert_eq!(
                    a.has_line_of_sight(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        b
                    ),
                    None,
                    "a gone target"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn random_teleport_drops_to_the_ground_and_honours_the_avoid_tag() {
        with_game(|game| {
            game.with_turn(|game, lp2| {
                floor_and_zombies(game, lp2);
                let zombie = game.living(lp2, game.entity(lp2, 12).unwrap()).unwrap();
                let at =
                    |_game: &sunrise_gameplay::game::ServerGame<'_>,
                     lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                        let key = entity_key(lp, 12).unwrap();
                        lp.common.lv.store.base(key).unwrap().position()
                    };
                // From six blocks up it lands on the floor, one block lower per
                // step down (`randomTeleport`).
                assert!(zombie.random_teleport(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp: lp2 },
                    [4.5, 70.0, 4.5],
                    None
                ));
                assert_eq!(at(game, lp2), Vec3::new(4.5, 64.0, 4.5));
                assert_eq!(
                    lp2.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp2, 12).unwrap())
                        .unwrap()
                        .server_old()
                        .pos,
                    at(game, lp2)
                );
                // No ground below (outside the floor): it stays.
                assert!(!zombie.random_teleport(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp: lp2 },
                    [12.5, 70.0, 12.5],
                    None
                ));
                assert_eq!(at(game, lp2), Vec3::new(4.5, 64.0, 4.5));
                // Ground in the avoid tag: bedrock is in the enderman's.
                let bedrock = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:bedrock")
                    .unwrap();
                lp2.common.lv.world.set(-4, 63, -4, bedrock).unwrap();
                assert!(!zombie.random_teleport(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp: lp2 },
                    [-3.5, 66.0, -3.5],
                    Some("minecraft:enderman_does_not_teleport_to"),
                ));
                assert!(zombie.random_teleport(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp: lp2 },
                    [-3.5, 66.0, -3.5],
                    None
                ));
                assert_eq!(at(game, lp2), Vec3::new(-3.5, 64.0, -3.5));
                assert!(!zombie.random_teleport(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp: lp2 },
                    [f64::NAN, 66.0, 0.5],
                    None
                ));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn dimensions_follow_the_pose_asked() {
        use std::sync::{
            Arc,
            atomic::{AtomicI32, AtomicUsize},
        };
        use sunrise_gameplay::game::server_side::lan::LanSettings;
        use sunrise_protocol::packets::configuration::ClientInformation;
        use sunrise_sim::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};

        with_game(|game| {
            game.with_turn(|game, lp| {
                let settings = LanSettings {
                    port: 0,
                    guest_commands: false,
                    force_game_mode: false,
                };
                let net = NetConfig {
                    listen: false,
                    announce: false,
                    lod_distance: 0,
                    ..NetConfig::lan(0, String::new(), 2)
                };
                let config = HubConfig {
                    default_game_mode: 0,
                    guest_commands: false,
                    force_game_mode: false,
                    hardcore: false,
                    view_distance: 2,
                    simulation_distance: 2,
                    allow_flight: true,
                    seed: 0,
                    max_players: 2,
                    integrated: true,
                    levels: game.server.level_shapes.clone(),
                    level_seeds: game.server.levels.0.runtime.seeds(),
                };
                game.lan_host(lp, settings, net, config).unwrap();
                let (tx, _rx) = std::sync::mpsc::channel();
                let key = sunrise_sim::lan::PlayerSlab::allocate(
                    &mut game.server.players,
                    sunrise_sim::lan::ActorIdentity {
                        conn: 12,
                        uuid: 12,
                        entity_id: 12,
                        fake: false,
                        name: "guest12".to_owned().into(),
                    },
                )
                .unwrap();
                game.server
                    .players
                    .get_mut(key)
                    .unwrap()
                    .body_parts()
                    .seed([3.0, 64.0, 5.0]);
                let mut guest = Guest::new(
                    key,
                    Joined {
                        conn: 12,
                        uuid: 12,
                        name: "guest12".to_owned(),
                        properties: Vec::new(),
                        info: ClientInformation::new(8),
                        brand: String::new(),
                        sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                        latency: Arc::new(AtomicI32::new(0)),
                        address: "127.0.0.1:1".parse().unwrap(),
                        expected: false,
                    },
                    12,
                    [3.0, 64.0, 5.0],
                    10,
                );
                guest.placed = true;
                let motion =
                    sunrise_sim::motion::PlayerMotion::new(game.motion, Vec3::new(3.0, 64.0, 5.0));
                game.server
                    .players
                    .get_mut(key)
                    .unwrap()
                    .body_parts()
                    .body
                    .install(|_| Box::new(motion));
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .push(guest, &mut game.server.players);
                let living = game.living(lp, game.entity(lp, 12).unwrap()).unwrap();

                // Avatar.POSES: the box of each stance a player takes.
                assert_eq!(
                    living.dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Standing
                    ),
                    Some([f64::from(0.6_f32), f64::from(1.8_f32), f64::from(1.62_f32)])
                );
                assert_eq!(
                    living.dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Crouching
                    ),
                    Some([f64::from(0.6_f32), f64::from(1.5_f32), f64::from(1.27_f32)])
                );
                assert_eq!(
                    living.dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Swimming
                    ),
                    Some([f64::from(0.6_f32), f64::from(0.6_f32), f64::from(0.4_f32)])
                );

                // LivingEntity.SLEEPING_DIMENSIONS: the fixed 0.2 box, scale off.
                assert_eq!(
                    living.dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Sleeping
                    ),
                    Some([f64::from(0.2_f32), f64::from(0.2_f32), f64::from(0.2_f32)])
                );

                // The stances a player never takes answer standing, as

                // Avatar.getDefaultDimensions' fallback does.
                assert_eq!(
                    living.dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Roaring
                    ),
                    Some([f64::from(0.6_f32), f64::from(1.8_f32), f64::from(1.62_f32)])
                );
                assert!(game.living_set_attribute_base(lp, living, "minecraft:scale", 2.0));
                assert_eq!(
                    living.dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Dying
                    ),
                    Some([f64::from(0.2_f32), f64::from(0.2_f32), f64::from(1.62_f32)]),
                    "Avatar.POSES dying dimensions remain fixed even at scale 2"
                );
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .remove_where(&mut game.server.players, |_| false);
                assert_eq!(
                    living.dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Sleeping
                    ),
                    None,
                    "a gone player must not acquire sleeping dimensions"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn camel_sitting_is_lower_even_while_standing() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                floor_and_zombies(game, lp);
                let ty = game.res.mob_types().get("minecraft:camel").unwrap().clone();
                let mob = Mob::new(ty, 0.0);
                let base = EntityBase::new(
                    EntityId::new(20).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, 20],
                    Vec3::new(0.5, 64.0, 0.5),
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, base, ColdBase::new(), mob);
                let camel = game.living(lp, game.entity(lp, 20).unwrap()).unwrap();
                let standing = camel
                    .dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Standing,
                    )
                    .unwrap();
                // Camel.getDefaultDimensions: the sitting box 1.43 lower, its eyes
                // at 0.845 (`sitting_dims`), asked of a camel that stands.
                let sitting = camel
                    .dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Sitting,
                    )
                    .unwrap();
                assert_eq!(
                    sitting,
                    [
                        f64::from(1.7_f32),
                        f64::from(sunrise_sim::mobs::camel::sitting_dims(false).1),
                        f64::from(sunrise_sim::mobs::camel::sitting_dims(false).2)
                    ]
                );
                assert!(standing[1] > sitting[1]);
                // A camel that sits is in the sitting pose, so its own box is the
                // sitting one — but the standing pose still answers the standing
                // box, as `getDefaultDimensions` reads the pose asked for.
                let key = entity_key(lp, 20).unwrap();
                let mob = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
                mob.extra.camel_sitting = true;
                let own = mob.dims();
                assert_eq!(own, (sitting[0], sitting[1], sitting[2]));
                let still_standing = camel
                    .dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Standing,
                    )
                    .unwrap();
                assert_eq!(still_standing, standing);
                let gone = game.entity(lp, 20).unwrap();
                assert!(game.entity_discard(lp, gone));
                assert_eq!(
                    camel.dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Sitting
                    ),
                    None
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn goat_long_jump_scales_the_box_by_seven_tenths() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                floor_and_zombies(game, lp);
                let ty = game.res.mob_types().get("minecraft:goat").unwrap().clone();
                let mob = Mob::new(ty, 0.0);
                let base = EntityBase::new(
                    EntityId::new(21).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, 21],
                    Vec3::new(0.5, 64.0, 0.5),
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, base, ColdBase::new(), mob);
                let goat = game.living(lp, game.entity(lp, 21).unwrap()).unwrap();
                let standing = goat
                    .dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Standing,
                    )
                    .unwrap();
                let long_jump = goat
                    .dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::LongJumping,
                    )
                    .unwrap();
                for (asked, is) in standing.iter().zip(&long_jump) {
                    assert!(
                        (is - asked * f64::from(0.7_f32)).abs() < 1.0e-6,
                        "{is} is seven tenths of {asked}"
                    );
                }
                // The pose the goat is in (`Entity.setPose` of a long jump) gives
                // the same box through `dims`.
                let key = entity_key(lp, 21).unwrap();
                let mob = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
                mob.extra.pose = sunrise_sim::mobs::sync::LONG_JUMPING;
                assert_eq!(mob.dims(), (long_jump[0], long_jump[1], long_jump[2]));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn warden_digging_answers_low_in_every_pose() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                floor_and_zombies(game, lp);
                let ty = game
                    .res
                    .mob_types()
                    .get("minecraft:warden")
                    .unwrap()
                    .clone();
                let mob = Mob::new(ty, 0.0);
                let base = EntityBase::new(
                    EntityId::new(22).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, 22],
                    Vec3::new(0.5, 64.0, 0.5),
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, base, ColdBase::new(), mob);
                let warden = game.living(lp, game.entity(lp, 22).unwrap()).unwrap();
                let key = entity_key(lp, 22).unwrap();
                let base = lp.common.lv.store.base(key).unwrap();
                let mob = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
                sunrise_sim::mobs::sync::set_pose(mob, base, sunrise_sim::mobs::sync::DIGGING);
                // Warden.getDefaultDimensions reads its own state, not the pose
                // asked for: a metre tall, its eyes at 0.85, however asked —
                // except the fixed 0.2 box every pose sleeps in.
                for pose in [Pose::Standing, Pose::LongJumping, Pose::Sitting] {
                    let dims = warden
                        .dimensions_for_pose(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            pose,
                        )
                        .unwrap();
                    assert_eq!(dims[1], 1.0, "a metre tall in {pose:?}");
                    assert_eq!(dims[2], f64::from(0.85_f32), "the eyes at 0.85 in {pose:?}");
                }
                assert_eq!(
                    warden
                        .dimensions_for_pose(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            Pose::Sleeping
                        )
                        .unwrap(),
                    [f64::from(0.2_f32), f64::from(0.2_f32), f64::from(0.2_f32)]
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn villager_sleeping_answers_the_sleeping_box() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                floor_and_zombies(game, lp);
                let ty = game
                    .res
                    .mob_types()
                    .get("minecraft:villager")
                    .unwrap()
                    .clone();
                let mob = Mob::new(ty, 0.0);
                let base = EntityBase::new(
                    EntityId::new(23).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, 23],
                    Vec3::new(0.5, 64.0, 0.5),
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, base, ColdBase::new(), mob);
                let villager = game.living(lp, game.entity(lp, 23).unwrap()).unwrap();
                let standing = villager
                    .dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Standing,
                    )
                    .unwrap();
                let key = entity_key(lp, 23).unwrap();
                let mob = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
                mob.extra.ints[1] = 1;
                let own = mob.dims();
                // LivingEntity.SLEEPING_DIMENSIONS, and the pose the villager is
                // in while it sleeps (`LivingEntity.startSleeping`).
                let sleeping = villager
                    .dimensions_for_pose(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        Pose::Sleeping,
                    )
                    .unwrap();
                assert_eq!(
                    sleeping,
                    [f64::from(0.2_f32), f64::from(0.2_f32), f64::from(0.2_f32)]
                );
                assert_eq!(own, (sleeping[0], sleeping[1], sleeping[2]));
                // Asked for the standing pose, the sleeping villager answers its
                // standing box (the eye height that lays it in the bed).
                assert_eq!(
                    villager
                        .dimensions_for_pose(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            Pose::Standing
                        )
                        .unwrap(),
                    standing
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn no_action_time_and_pathfinding_malus_reach_the_mob() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                floor_and_zombies(game, lp);
                let mob = game.mob(lp, game.entity(lp, 12).unwrap()).unwrap();
                assert_eq!(
                    mob.no_action_time(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(0)
                );
                assert!(mob.set_no_action_time(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    650
                ));
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .ai
                        .no_action_time,
                    650
                );
                assert_eq!(
                    mob.no_action_time(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(650)
                );

                // `noActionTime` is a Java `int`: the tick past `i32::MAX` wraps
                // instead of panicking. Kept so it cannot despawn meanwhile.
                assert!(mob.set_persistence_required(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                ));
                assert!(mob.set_no_action_time(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    i32::MAX
                ));
                game.tick_mobs(lp).unwrap();
                let after = mob
                    .no_action_time(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp,
                    })
                    .unwrap();
                assert!(after < 0, "wrapped past i32::MAX, got {after}");
                assert!(mob.set_no_action_time(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    650
                ));

                assert_eq!(
                    mob.pathfinding_malus(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        PathType::Water
                    ),
                    Some(8.0)
                );
                assert!(mob.set_pathfinding_malus(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    PathType::Water,
                    -1.0
                ));
                assert_eq!(
                    mob.pathfinding_malus(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        PathType::Water
                    ),
                    Some(-1.0)
                );
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .malus(PathType::Water),
                    -1.0,
                    "the pathfinder reads the same override"
                );
                assert_eq!(
                    mob.pathfinding_malus(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        PathType::Lava
                    ),
                    Some(-1.0)
                );
                assert!(!mob.set_pathfinding_malus(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    PathType::Water,
                    f32::NAN
                ));

                let gone = game.entity(lp, 12).unwrap();
                assert!(game.entity_discard(lp, gone));
                assert_eq!(
                    mob.no_action_time(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert!(!mob.set_no_action_time(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    1
                ));
                assert_eq!(
                    mob.pathfinding_malus(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        PathType::Water
                    ),
                    None
                );
            });
        });
    }
}
