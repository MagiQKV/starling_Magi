#![cfg(test)]
use mod_api::{ArrowPickup, Deflection, EntityRef, PierceLevelError, ProjectileRef};
use sunrise_core::geometry::Vec3;
use sunrise_sim::entities::arrows::Pickup;
use sunrise_sim::mobs::Who;
use sunrise_sim::projectiles::Projectile;
use sunrise_sim::projectiles::ProjectileKind;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::with_game;
    use super::*;
    use mod_api::WorldEpoch;
    use sunrise_core::random::{EntityRandom, LegacyRandom, RandomSource};
    use sunrise_gameplay::game::server_side::ServerTurn;
    use sunrise_gameplay_common::game::boats_common::Boat;
    use sunrise_gameplay_common::game::fireworks::Rocket;
    use sunrise_gameplay_common::game::test_fixtures::fixture_resident_column;
    use sunrise_sim::projectiles::{Hit, ProjectileWorld};
    use sunrise_sim::store::entity_store::FamilyBody;
    use sunrise_sim::store::key::EntityKey;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase, uuid_to_u128},
        cold::ColdBase,
    };
    use sunrise_sim::thrown_trident::ThrownTrident;
    use sunrise_sim::{mobs::Mob, motion::PlayerMotion};

    fn own_random() -> EntityRandom {
        EntityRandom::own(LegacyRandom::new(0))
    }

    fn next_draw(lp: &ServerTurn, key: EntityKey) -> f32 {
        lp.common
            .lv
            .store
            .cold(key)
            .unwrap()
            .random
            .clone()
            .unwrap()
            .next_float()
    }

    fn step(
        lp: &ServerTurn,
        key: EntityKey,
        p: &mut Projectile,
        scene: &impl ProjectileWorld,
    ) -> Hit {
        let base = lp.common.lv.store.base(key).unwrap();
        let (mut pos, mut vel) = (base.position(), base.velocity);
        let mut random = lp
            .common
            .lv
            .store
            .cold(key)
            .unwrap()
            .random
            .clone()
            .unwrap();
        p.tick(scene, &mut pos, &mut vel, &mut random).1
    }

    fn admit_zombie(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> EntityKey {
        admit_zombie_moving(game, lp, id, Vec3::ZERO)
    }

    fn admit_zombie_moving(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        velocity: Vec3,
    ) -> EntityKey {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let mob = Mob::new(kind, 0.0);
        let mut base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            Vec3::ZERO,
            DEFAULT_MAX_AIR,
        );
        base.velocity = velocity;
        game.admit_new_mob(lp, base, ColdBase::new(), mob)
    }

    fn admit_boat(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        at: Vec3,
    ) -> u32 {
        admit_boat_moving(game, lp, at, Vec3::ZERO).0
    }

    fn admit_boat_moving(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        at: Vec3,
        velocity: Vec3,
    ) -> (u32, EntityKey) {
        let id = game.take_entity_id();
        let kind = mod_api::__private::resolved_entity_type_key("minecraft:oak_boat").unwrap();
        let mut base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            kind,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        base.velocity = velocity;
        let key = game.admit_new_boat(lp, base, ColdBase::new(), Boat::new("oak".into(), at, 0.0));
        (id, key)
    }

    #[test]
    #[ignore = "daily"]
    fn a_boat_owned_snowball_excludes_its_owner_until_it_leaves() {
        use sunrise_core::geometry::Aabb;
        struct Air(Vec<(Who, Aabb)>);
        impl ProjectileWorld for Air {
            fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
                None
            }
            fn in_water(&self, _: Aabb) -> bool {
                false
            }
            fn targets(&self) -> &[(Who, Aabb)] {
                &self.0
            }
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
            fixture_resident_column(&mut lp.common.lv.world, (0, 0));
            fixture_resident_column(&mut lp.common.lv.world, (-1, 0));
            game.options.dedicated = Some(Vec::new());
            let boat_id = admit_boat(game, lp, Vec3::ZERO);
            let boat = game.entity(lp, boat_id).unwrap();
            let p = Projectile::new(ProjectileKind::Snowball, Vec3::new(-1.1, 0.2, 0.0), None);
            let (key, id) = game
                .add_projectile(lp, p, Vec3::new(1.0, 0.0, 0.0), sunrise_sim::save::Constructed::from_random(own_random()))
                .unwrap();
            let entity = game.entity(lp, id).unwrap();
            let projectile = game.projectile(lp, entity).unwrap();
            assert!(game.projectile_set_owner(lp, projectile, Some(boat)));
            assert_eq!(game.projectile_owner(lp, projectile), Some(boat));
            let scene = Air(game.pickable_object_targets(lp));
            let mut p = lp.common.lv.bodies.projectiles.get(key).unwrap().clone();
            assert!(!p.left_owner);
            assert_eq!(p.owner, None, "a vehicle must not credit a living attacker");
            let saved = uuid_to_u128(game.uuid_for(lp, boat_id));
            assert_eq!(p.owner_ref.map(|owner| owner.uuid()), Some(saved));
            let mut control = p.clone();
            control.owner = Some(Who::Mob(boat_id));
            assert_eq!(step(lp, key, &mut control, &scene), Hit::None);
            let mut returned = p.clone();
            returned.left_owner = true;
            assert!(
                matches!(step(lp, key, &mut returned, &scene), Hit::Entity { who: Who::Mob(id), .. } if id == boat_id)
            );
            assert_eq!(step(lp, key, &mut p, &scene), Hit::None);
            // Reload mid-flight, before leftOwner: the UUID restores exclusion too.
            let keys = std::collections::HashSet::from([(-1, 0)]);
            let (_, tag) = game.save_projectile(lp, key, &keys).unwrap();
            game.load_listed(lp, "minecraft:snowball", Some([1, 2, 3, 4]), None, tag)
                .unwrap();
            let loaded_key = lp
                .common
                .lv
                .bodies
                .projectiles
                .iter()
                .map(|(loaded, _)| loaded)
                .find(|loaded| *loaded != key)
                .unwrap();
            let mut loaded = lp.common.lv.bodies.projectiles.get(loaded_key).unwrap().clone();
            assert!(!loaded.left_owner);
            assert_eq!(loaded.owner, None);
            assert_eq!(step(lp, loaded_key, &mut loaded, &scene), Hit::None);
        });
        });
    }

    fn arrow(owner: Who) -> Projectile {
        let kind = ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        };
        Projectile::new(kind, Vec3::new(0.0, 64.0, 0.0), Some(owner))
    }

    #[test]
    #[ignore = "daily"]
    fn projectile_handles_read_and_write_owner_deflection_and_arrow_state() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                game.options.dedicated = Some(Vec::new());
                admit_zombie(game, lp, 99);
                let mob = game.entity(lp, 99).unwrap();
                let (key, id) = game
                    .add_projectile(
                        lp,
                        arrow(Who::Mob(99)),
                        Vec3::new(1.0, 2.0, 3.0),
                        sunrise_sim::save::Constructed::from_random(own_random()),
                    )
                    .unwrap();
                let entity = game.entity(lp, id).unwrap();
                assert!(game.projectile(lp, mob).is_none());
                let handle = game.projectile(lp, entity).unwrap();
                assert_eq!(handle.entity(), entity);

                assert_eq!(
                    handle.owner(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(mob)
                );
                assert!(handle.set_owner(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    None
                ));
                assert_eq!(
                    handle.owner(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert_eq!(
                    lp.common.lv.bodies.projectiles.get(key).unwrap().owner,
                    None
                );
                assert!(handle.set_owner(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(mob)
                ));
                assert_eq!(
                    handle.owner(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(mob)
                );
                assert_eq!(
                    lp.common.lv.bodies.projectiles.get(key).unwrap().owner,
                    Some(Who::Mob(99))
                );
                // A non-living owner has collision identity but no living hit credit.
                let boat_id = admit_boat(game, lp, Vec3::ZERO);
                let boat = game.entity(lp, boat_id).unwrap();
                assert!(handle.set_owner(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(boat)
                ));
                assert_eq!(
                    handle.owner(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(boat)
                );
                let projectile = lp.common.lv.bodies.projectiles.get(key).unwrap();
                assert_eq!(projectile.owner, None);
                assert_eq!(projectile.owner_vehicle, Some(boat_id));
                let saved = uuid_to_u128(game.uuid_for(lp, boat_id));
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .projectiles
                        .get(key)
                        .unwrap()
                        .owner_ref
                        .map(|owner| owner.uuid()),
                    Some(saved)
                );
                assert!(handle.set_owner(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(mob)
                ));

                assert_eq!(
                    handle.pierce_level(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Ok(0)
                );
                let role = game.options.execution_role;
                game.options.execution_role =
                    sunrise_gameplay_common::game::execution_role::ExecutionRole::Client;
                assert_eq!(
                    handle.pierce_level(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Err(PierceLevelError::WrongSide)
                );
                assert_eq!(
                    handle.set_pierce_level(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        1
                    ),
                    Err(PierceLevelError::WrongSide)
                );
                game.options.execution_role = role;
                for level in [i8::MIN, -1, 0, 1, i8::MAX] {
                    assert_eq!(
                        handle.set_pierce_level(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            level
                        ),
                        Ok(())
                    );
                    assert_eq!(
                        handle.pierce_level(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Ok(level)
                    );
                }
                assert_eq!(
                    handle.pickup(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(ArrowPickup::Disallowed)
                );
                assert!(handle.set_pickup(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    ArrowPickup::CreativeOnly
                ));
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .projectiles
                        .get(key)
                        .unwrap()
                        .arrow
                        .as_ref()
                        .unwrap()
                        .pickup,
                    Pickup::CreativeOnly
                );
                assert_eq!(
                    handle.base_damage(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(2.0)
                );
                assert!(handle.set_base_damage(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    7.5
                ));
                assert_eq!(
                    handle.base_damage(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(7.5)
                );
                assert!(handle.set_base_damage(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    f64::NAN
                ));
                assert!(
                    handle
                        .base_damage(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .unwrap()
                        .is_nan()
                );
                assert_eq!(
                    handle.critical(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(false)
                );
                assert!(handle.set_critical(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));
                assert!(lp.common.lv.bodies.projectiles.get(key).unwrap().critical());

                // REVERSE: one float from the projectile's `Entity.random`, then
                // the scaled velocity.
                let draw = next_draw(lp, key);
                let yaw = lp.common.lv.bodies.projectiles.get(key).unwrap().yaw;
                assert!(handle.deflect(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Deflection::Reverse,
                    None,
                    None,
                    false,
                    [0.2; 3]
                ));
                let p = lp.common.lv.bodies.projectiles.get(key).unwrap();
                assert_eq!(
                    lp.common.lv.store.base(key).unwrap().velocity,
                    Vec3::new(1.0 * (-0.2 * 0.5), 2.0 * (-0.2 * 0.5), 3.0 * (-0.2 * 0.5))
                );
                assert_eq!(p.yaw, yaw + (170.0 + draw * 20.0));
                assert_eq!(p.owner, None);
                assert!(lp.common.lv.store.sync(key).is_some_and(|bits| {
                    bits.contains(sunrise_sim::store::entity_store::SyncBits::NEEDS)
                }));

                // AIM_DEFLECT along the deflector's look, scaled by the power.
                let look = game.entity_view_vector(lp, mob).unwrap();
                assert!(handle.deflect(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Deflection::AimDeflect,
                    Some(mob),
                    Some(mob),
                    true,
                    [2.0; 3]
                ));
                assert_eq!(
                    lp.common.lv.store.base(key).unwrap().velocity,
                    Vec3::new(look[0] * 2.0, look[1] * 2.0, look[2] * 2.0)
                );
                assert_eq!(
                    lp.common.lv.bodies.projectiles.get(key).unwrap().owner,
                    Some(Who::Mob(99))
                );

                // MOMENTUM_DEFLECT of a mob that has not moved has no direction.
                assert!(handle.deflect(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Deflection::MomentumDeflect,
                    Some(mob),
                    None,
                    false,
                    [1.0; 3]
                ));
                assert_eq!(lp.common.lv.store.base(key).unwrap().velocity, Vec3::ZERO);

                // A hurting projectile's acceleration: 0.1 by an attack, else halved.
                let mut fired = Vec3::ZERO;
                let mut ball = Projectile::fireball(
                    ProjectileKind::LargeFireball { power: 1 },
                    Vec3::ZERO,
                    None,
                    [1.0, 0.0, 0.0],
                    &mut fired,
                );
                ball.acceleration = 0.1;
                let (ball_key, ball_id) = game
                    .add_projectile(
                        lp,
                        ball,
                        fired,
                        sunrise_sim::save::Constructed::from_random(own_random()),
                    )
                    .unwrap();
                let ball = game
                    .projectile(lp, game.entity(lp, ball_id).unwrap())
                    .unwrap();
                assert_eq!(
                    ball.pierce_level(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Err(PierceLevelError::NotArrow)
                );
                assert_eq!(
                    ball.set_pierce_level(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        1
                    ),
                    Err(PierceLevelError::NotArrow)
                );
                assert_eq!(
                    ball.pickup(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert_eq!(
                    ball.base_damage(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert!(!ball.set_critical(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));
                assert!(ball.deflect(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Deflection::Reverse,
                    None,
                    None,
                    false,
                    [1.0; 3]
                ));
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .projectiles
                        .get(ball_key)
                        .unwrap()
                        .acceleration,
                    0.05
                );
                assert!(ball.deflect(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Deflection::Reverse,
                    None,
                    None,
                    true,
                    [1.0; 3]
                ));
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .projectiles
                        .get(ball_key)
                        .unwrap()
                        .acceleration,
                    0.1
                );

                let stale = ProjectileRef::new(EntityRef::new(
                    WorldEpoch::new(entity.epoch().get() + 1),
                    entity.id(),
                    mod_api::Incarnation::ENTITY,
                ));
                assert_eq!(
                    stale.pierce_level(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Err(PierceLevelError::Stale)
                );
                assert_eq!(
                    stale.set_pierce_level(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        1
                    ),
                    Err(PierceLevelError::Stale)
                );
                assert_eq!(
                    stale.owner(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert!(!stale.set_pickup(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    ArrowPickup::Allowed
                ));
                assert!(!stale.deflect(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Deflection::Reverse,
                    None,
                    None,
                    false,
                    [1.0; 3]
                ));
                let taken = lp.common.lv.bodies.projectiles.remove(key).unwrap();
                assert!(
                    handle
                        .base_damage(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .is_none()
                );
                lp.common.lv.bodies.projectiles.insert(key, taken);
            });
        });
    }

    /// A player entity for the tests: the host's player standing in for a guest.
    fn player(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ) -> EntityRef {
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
        sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(game, lp, 20, 123);
        game.entity(lp, 20).unwrap()
    }

    fn admit_trident(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut ServerTurn,
        id: u32,
        at: Vec3,
        velocity: Vec3,
    ) -> EntityKey {
        let mut base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            mod_api::__private::entity_types::TRIDENT,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        base.velocity = velocity;
        let trident = ThrownTrident::remote(at, 10.0, 0.0);
        game.spawn_trident(lp, base, trident, own_random()).unwrap()
    }

    fn admit_rocket(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut ServerTurn,
        id: u32,
        at: Vec3,
        velocity: Vec3,
    ) -> EntityKey {
        let kind = mod_api::__private::entity_types::FIREWORK_ROCKET;
        let mut base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            kind,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        base.velocity = velocity;
        let rocket = Rocket::remote(at);
        let bounds = rocket.bounds_of(at);
        sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
            game,
            lp,
            base,
            ColdBase::with_random(own_random()),
            bounds,
            FamilyBody::for_kind(kind),
            &[],
            true,
            move |bodies, key| {
                bodies.rockets.insert(key, rocket);
            },
        )
        .unwrap()
    }

    #[test]
    #[ignore = "daily"]
    fn trident_and_rocket_handles_narrow_and_turn_with_their_own_random() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                game.options.dedicated = Some(Vec::new());
                let player = player(game, lp);
                let trident_id = game.take_entity_id();
                let tkey = admit_trident(
                    game,
                    lp,
                    trident_id,
                    Vec3::new(0.0, 64.0, 0.0),
                    Vec3::new(1.0, 2.0, 3.0),
                );
                let mut expect = own_random();
                let rocket_id = game.take_entity_id();
                let rkey = admit_rocket(
                    game,
                    lp,
                    rocket_id,
                    Vec3::new(0.0, 70.0, 0.0),
                    Vec3::new(2.0, 4.0, 6.0),
                );
                let mut rocket_random = own_random();

                let trident = game
                    .projectile(lp, game.entity(lp, trident_id).unwrap())
                    .unwrap();
                let rocket = game
                    .projectile(lp, game.entity(lp, rocket_id).unwrap())
                    .unwrap();
                // A trident or rocket has no arrow state: those reads are None.
                assert_eq!(
                    trident.pickup(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert_eq!(
                    rocket.base_damage(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert!(!rocket.set_critical(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));

                // A trident a player threw keeps a player owner.
                assert!(!trident.set_owner(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    None
                ));
                assert!(trident.set_owner(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(player)
                ));
                assert_eq!(lp.common.lv.bodies.tridents.get(tkey).unwrap().guest, None);
                admit_zombie(game, lp, 99);
                let mob = game.entity(lp, 99).unwrap();
                assert!(!trident.set_owner(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(mob)
                ));

                // REVERSE: one float from the trident's own random, the level's untouched.
                let level = lp.common.lv.world.random.get().clone().next_float();
                let draw = expect.next_float();
                assert!(trident.deflect(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Deflection::Reverse,
                    None,
                    Some(player),
                    false,
                    [0.02, 0.2, 0.02]
                ));
                assert_eq!(
                    lp.common.lv.store.base(tkey).unwrap().velocity,
                    Vec3::new(1.0 * (-0.02 * 0.5), 2.0 * (-0.2 * 0.5), 3.0 * (-0.02 * 0.5))
                );
                assert_eq!(
                    lp.common.lv.bodies.tridents.get(tkey).unwrap().yaw,
                    10.0 + (170.0 + draw * 20.0)
                );
                assert_eq!(next_draw(lp, tkey), expect.next_float());
                assert_eq!(lp.common.lv.world.random.get().clone().next_float(), level);
                // No owner for a trident a player threw: refused, nothing changed.
                let velocity = lp.common.lv.store.base(tkey).unwrap().velocity;
                assert!(!trident.deflect(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Deflection::Reverse,
                    None,
                    None,
                    false,
                    [1.0; 3]
                ));
                assert_eq!(lp.common.lv.store.base(tkey).unwrap().velocity, velocity);

                // A rocket: owner, then REVERSE, then an owner of none.
                assert_eq!(
                    rocket.owner(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert!(rocket.set_owner(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(mob)
                ));
                assert_eq!(
                    rocket.owner(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(mob)
                );
                assert_eq!(
                    lp.common.lv.bodies.rockets.get(rkey).unwrap().owner,
                    Some(Who::Mob(99))
                );
                let _ = rocket_random.next_float();
                assert!(rocket.deflect(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Deflection::Reverse,
                    None,
                    None,
                    false,
                    [0.5; 3]
                ));
                assert_eq!(
                    lp.common.lv.store.base(rkey).unwrap().velocity,
                    Vec3::new(-0.5, -1.0, -1.5)
                );
                assert_eq!(next_draw(lp, rkey), rocket_random.next_float());
                assert_eq!(
                    rocket.owner(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );

                // A rocket keeps an owner that is neither player nor mob, across a
                // save too, but a player's trident still refuses one.
                let boat_id = admit_boat(game, lp, Vec3::ZERO);
                let boat = game.entity(lp, boat_id).unwrap();
                assert!(!trident.set_owner(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(boat)
                ));
                assert!(rocket.set_owner(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(boat)
                ));
                assert_eq!(
                    rocket.owner(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(boat)
                );
                assert_eq!(lp.common.lv.bodies.rockets.get(rkey).unwrap().owner, None);
                let saved = uuid_to_u128(game.uuid_for(lp, boat_id));
                let at = lp.common.lv.store.base(rkey).unwrap();
                let pose = (at.position(), at.velocity);
                let tag = lp.common.lv.bodies.rockets.get(rkey).unwrap().to_nbt(
                    [9; 4],
                    pose,
                    None,
                    None,
                    game.res.items(),
                );
                let back = Rocket::from_nbt(
                    sunrise_sim::entity_nbt::firework_rocket_from_nbt(&tag, None).unwrap(),
                );
                assert_eq!(back.owner_ref.map(|owner| owner.uuid()), Some(saved));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn deflection_follows_vanilla_for_wind_charges_owners_random_and_known_speed() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                game.options.dedicated = Some(Vec::new());
                let player = player(game, lp);
                let mob_key = admit_zombie_moving(game, lp, 99, Vec3::new(5.0, 0.0, 0.0));
                let mob = game.entity(lp, 99).unwrap();

                // A wind charge refuses for its first five ticks, with no change and no draw.
                let (charge_key, charge_id) = game
                    .add_projectile(
                        lp,
                        Projectile::new(ProjectileKind::WindCharge, Vec3::ZERO, Some(Who::Mob(99))),
                        Vec3::new(0.0, 1.0, 0.0),
                        sunrise_sim::save::Constructed::from_random(own_random()),
                    )
                    .unwrap();
                let charge = game
                    .projectile(lp, game.entity(lp, charge_id).unwrap())
                    .unwrap();
                let random = next_draw(lp, charge_key);
                for left in 1..=5 {
                    lp.common
                        .lv
                        .bodies
                        .projectiles
                        .get_mut(charge_key)
                        .unwrap()
                        .no_deflect_ticks = left;
                    assert!(!charge.deflect(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Deflection::Reverse,
                        None,
                        None,
                        true,
                        [1.0; 3]
                    ));
                    let p = lp.common.lv.bodies.projectiles.get(charge_key).unwrap();
                    assert_eq!(
                        lp.common.lv.store.base(charge_key).unwrap().velocity,
                        Vec3::new(0.0, 1.0, 0.0)
                    );
                    assert_eq!(p.owner, Some(Who::Mob(99)));
                    assert_eq!(next_draw(lp, charge_key), random);
                }
                lp.common
                    .lv
                    .bodies
                    .projectiles
                    .get_mut(charge_key)
                    .unwrap()
                    .no_deflect_ticks = 0;

                // REVERSE of a non-arrow takes one float from its own random, not the level's.
                let level = lp.common.lv.world.random.get().clone().next_float();
                let mut expect = lp
                    .common
                    .lv
                    .store
                    .cold(charge_key)
                    .unwrap()
                    .random
                    .clone()
                    .unwrap();
                let _ = expect.next_float();
                assert!(charge.deflect(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Deflection::Reverse,
                    None,
                    None,
                    true,
                    [1.0; 3]
                ));
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .projectiles
                        .get(charge_key)
                        .unwrap()
                        .owner,
                    None
                );
                assert_eq!(lp.common.lv.world.random.get().clone().next_float(), level);
                assert_eq!(next_draw(lp, charge_key), expect.next_float());

                // Setting a disallowed arrow's owner to a player allows pickup; `deflect`
                // takes the other overload and does not.
                let (shot_key, shot_id) = game
                    .add_projectile(
                        lp,
                        arrow(Who::Mob(99)),
                        Vec3::new(0.0, 0.0, 1.0),
                        sunrise_sim::save::Constructed::from_random(own_random()),
                    )
                    .unwrap();
                let arrow_ref = game
                    .projectile(lp, game.entity(lp, shot_id).unwrap())
                    .unwrap();
                assert_eq!(
                    arrow_ref.pickup(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(ArrowPickup::Disallowed)
                );
                assert!(arrow_ref.deflect(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Deflection::Reverse,
                    None,
                    Some(player),
                    false,
                    [1.0; 3]
                ));
                assert_eq!(
                    arrow_ref.pickup(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(ArrowPickup::Disallowed)
                );
                assert!(arrow_ref.set_owner(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(player)
                ));
                assert_eq!(
                    arrow_ref.pickup(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(ArrowPickup::Allowed)
                );

                // MOMENTUM_DEFLECT normalizes the known speed (the last move), not the velocity.
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(mob_key)
                    .unwrap()
                    .set_server_old_pos(Vec3::new(0.0, 0.0, -3.0));
                assert!(arrow_ref.deflect(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Deflection::MomentumDeflect,
                    Some(mob),
                    None,
                    true,
                    [2.0; 3]
                ));
                assert_eq!(
                    lp.common.lv.store.base(shot_key).unwrap().velocity,
                    Vec3::new(0.0, 0.0, 2.0)
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn momentum_follows_a_boats_displacement_and_a_refused_blow_still_attacks() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                game.options.dedicated = Some(Vec::new());
                // A boat that moved along +Z while its velocity points along +X.
                let (id, boat_key) =
                    admit_boat_moving(game, lp, Vec3::ZERO, Vec3::new(5.0, 0.0, 0.0));
                lp.common
                    .lv
                    .bodies
                    .boats
                    .get_mut(boat_key)
                    .unwrap()
                    .previous = Vec3::new(0.0, 0.0, -2.0);
                let boat = game.entity(lp, id).unwrap();
                assert_eq!(
                    game.native_entity_known_speed(lp, boat),
                    Some(Vec3::new(0.0, 0.0, 2.0))
                );
                let (shot_key, shot_id) = game
                    .add_projectile(
                        lp,
                        arrow(Who::Mob(99)),
                        Vec3::new(1.0, 0.0, 0.0),
                        sunrise_sim::save::Constructed::from_random(own_random()),
                    )
                    .unwrap();
                let arrow_ref = game
                    .projectile(lp, game.entity(lp, shot_id).unwrap())
                    .unwrap();
                assert!(arrow_ref.deflect(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Deflection::MomentumDeflect,
                    Some(boat),
                    None,
                    true,
                    [3.0; 3]
                ));
                assert_eq!(
                    lp.common.lv.store.base(shot_key).unwrap().velocity,
                    Vec3::new(0.0, 0.0, 3.0)
                );

                // A player's blow at a new wind charge: refused, yet the attack
                // charge resets and nothing about the charge changes.
                let (charge_key, _) = game
                    .add_projectile(
                        lp,
                        Projectile::new(ProjectileKind::WindCharge, Vec3::ZERO, Some(Who::Mob(99))),
                        Vec3::new(0.0, 1.0, 0.0),
                        sunrise_sim::save::Constructed::from_random(own_random()),
                    )
                    .unwrap();
                lp.pl.attack_ticks = 50;
                assert!(!game.deflect(lp, charge_key));
                assert_eq!(lp.pl.attack_ticks, 0);
                assert_eq!(
                    lp.common.lv.store.base(charge_key).unwrap().velocity,
                    Vec3::new(0.0, 1.0, 0.0)
                );
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .projectiles
                        .get(charge_key)
                        .unwrap()
                        .owner,
                    Some(Who::Mob(99))
                );
                lp.common
                    .lv
                    .bodies
                    .projectiles
                    .get_mut(charge_key)
                    .unwrap()
                    .no_deflect_ticks = 0;
                lp.pl.attack_ticks = 50;
                assert!(game.deflect(lp, charge_key));
                assert_eq!(lp.pl.attack_ticks, 0);
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .projectiles
                        .get(charge_key)
                        .unwrap()
                        .owner,
                    Some(Who::Player)
                );
            });
        });
    }
}
