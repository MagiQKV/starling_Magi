#![cfg(test)]

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::with_resident_game;
    use mod_api::{
        EntityId, EntityRef, Incarnation, MobRef, MoveToPathError, PathNode, WorldEpoch,
    };
    use std::sync::Arc;
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::server_side::native_mob_navigation::supplied_path_accepts;
    use sunrise_gameplay::game::server_side::{ServerAt, ServerAtRef};
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt6;
    use sunrise_level::chunk::Chunk;
    use sunrise_sim::mobs::Mob;
    use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
    use sunrise_sim::store::cold::ColdBase;
    use sunrise_sim::store::key::EntityKey;

    /// The live entity `id` names in this level.
    fn entity_key(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<EntityKey> {
        lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
    }

    fn mob_body(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> &Mob {
        lp.common
            .lv
            .bodies
            .mobs
            .get(entity_key(lp, id).unwrap())
            .unwrap()
    }

    fn admit_mob(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        mob: Mob,
        pos: Vec3,
    ) -> EntityKey {
        let base = EntityBase::new(
            EntityId::new(id).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            pos,
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(lp, base, ColdBase::new(), mob)
    }

    /// `moveTo(Path, speed)`'s boundary never gets stricter than vanilla's:
    /// finite coordinates and speed pass, a node count far above any vanilla
    /// search passes, and coordinates outside the block range are not refused
    /// (they are floored with the saturating cast and read as void air).
    #[test]
    fn a_supplied_path_only_refuses_non_finite_numbers() {
        let node = |x: f64, y: f64, z: f64| PathNode { x, y, z };
        assert!(supplied_path_accepts(&[], 1.0), "an empty path is taken");
        assert!(supplied_path_accepts(
            &[node(1.5, 64.0, -2.5), node(2.0, 64.0, -2.0)],
            0.3
        ));
        assert!(
            supplied_path_accepts(&[node(3.0e7, -3.0e7, 30_000_000.5)], 1.0),
            "past 30,000,000 is not refused"
        );
        assert!(
            supplied_path_accepts(&[node(1.0e300, -1.0e300, 0.0)], 1.0),
            "any finite coordinate is taken, floored by the saturating cast"
        );
        assert!(!supplied_path_accepts(&[node(f64::NAN, 64.0, 0.0)], 1.0));
        assert!(!supplied_path_accepts(
            &[node(0.0, f64::INFINITY, 0.0)],
            1.0
        ));
        assert!(!supplied_path_accepts(
            &[node(0.0, 64.0, f64::NEG_INFINITY)],
            1.0
        ));
        assert!(!supplied_path_accepts(&[node(0.0, 64.0, 0.0)], f64::NAN));
        assert!(
            !supplied_path_accepts(&[node(0.0, 64.0, 0.0)], f64::INFINITY),
            "a non-finite speed is refused as `move_to` refuses it"
        );
    }

    #[test]
    #[ignore = "daily"]
    fn navigation_starts_a_real_path_and_refuses_stale_handles() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                for x in 0..16 {
                    for z in 0..16 {
                        lp.common.lv.world.set(x, 64, z, stone).unwrap();
                    }
                }
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let zombie = Mob::new(kind, 0.0);
                let key = admit_mob(game, lp, 99, zombie, Vec3::new(3.5, 65.0, 3.5));
                let mut base = *lp.common.lv.store.base(key).unwrap();
                base.flags
                    .insert(sunrise_sim::store::base::BaseFlags::ON_GROUND);
                game.commit_base(lp, key, &base);
                let entity = game.entity(lp, 99).unwrap();
                let mob = game.mob(lp, entity).unwrap();
                assert_eq!(mob.is_done(&ServerAtRef { g: game, lp: &*lp }), Some(true));
                assert!(mob.move_to(&mut ServerAt { g: game, lp }, [10.5, 65.0, 3.5], 1.25));
                assert_eq!(mob.is_done(&ServerAtRef { g: game, lp: &*lp }), Some(false));
                assert_eq!(mob_body(lp, 99).ai.nav.speed_modifier, 1.25);
                assert!(!mob.move_to(&mut ServerAt { g: game, lp }, [f64::NAN, 65.0, 3.5], 1.0));
                assert_eq!(mob.is_done(&ServerAtRef { g: game, lp: &*lp }), Some(false));
                assert!(mob.stop(&mut ServerAt { g: game, lp }));
                assert_eq!(mob.is_done(&ServerAtRef { g: game, lp: &*lp }), Some(true));
                assert!(!mob.move_to(&mut ServerAt { g: game, lp }, [1000.0, 65.0, 0.0], 1.0));
                let compare_extreme = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                                       lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                                       extreme: f64,
                                       boundary: f64| {
                    let result =
                        mob.move_to(&mut ServerAt { g: game, lp }, [10.5, boundary, 3.5], 1.0);
                    let path = mob_body(lp, 99).ai.nav.path.clone();
                    mob.stop(&mut ServerAt { g: game, lp });
                    assert_eq!(
                        mob.move_to(&mut ServerAt { g: game, lp }, [10.5, extreme, 3.5], 1.0),
                        result
                    );
                    assert_eq!(mob_body(lp, 99).ai.nav.path, path);
                    mob.stop(&mut ServerAt { g: game, lp });
                };
                let top = f64::from(lp.common.lv.world.top_y() - 1);
                let bottom = f64::from(lp.common.lv.world.bottom_y());
                compare_extreme(game, lp, 2_000_000_000.0, top);
                compare_extreme(game, lp, -2_000_000_000.0, bottom);
                lp.common.lv.world.shape =
                    sunrise_level::chunk::LevelShape::new(0, 128, 128, true, false).unwrap();
                assert_eq!(lp.common.lv.world.shape.max_y(), 128);
                compare_extreme(game, lp, 2_000_000_000.0, 127.0);
                compare_extreme(game, lp, -2_000_000_000.0, 0.0);
                lp.common.lv.world.shape = sunrise_level::chunk::LevelShape::OVERWORLD;
                let stale = MobRef::new(EntityRef::new(
                    WorldEpoch::new(entity.epoch().get() + 1),
                    EntityId::new(99).unwrap(),
                    Incarnation::ENTITY,
                ));
                assert!(!stale.move_to(&mut ServerAt { g: game, lp }, [5.0, 65.0, 3.0], 1.0));
                assert!(!stale.stop(&mut ServerAt { g: game, lp }));
                assert_eq!(stale.is_done(&ServerAtRef { g: game, lp: &*lp }), None);
                let stand_base = EntityBase::new(
                    EntityId::new(102).unwrap(),
                    mod_api::__private::entity_types::ARMOR_STAND,
                    [0, 0, 0, 102],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_armor_stand(
                    lp,
                    stand_base,
                    ColdBase::new(),
                    sunrise_sim::entities::ArmorStand::new(Vec3::ZERO, 0.0),
                );
                let wrong = MobRef::new(game.entity(lp, 102).unwrap());
                assert!(!wrong.move_to(&mut ServerAt { g: game, lp }, [5.0, 65.0, 3.0], 1.0));
                assert!(!wrong.stop(&mut ServerAt { g: game, lp }));
                assert_eq!(wrong.is_done(&ServerAtRef { g: game, lp: &*lp }), None);
                let parrot = game
                    .res
                    .mob_types()
                    .get("minecraft:parrot")
                    .unwrap()
                    .clone();
                admit_mob(
                    game,
                    lp,
                    100,
                    Mob::new(parrot, 0.0),
                    Vec3::new(3.5, 66.0, 5.5),
                );
                let flying_entity = game.entity(lp, 100).unwrap();
                let flying = game.mob(lp, flying_entity).unwrap();
                assert!(flying.move_to(&mut ServerAt { g: game, lp }, [9.5, 66.0, 5.5], 1.0));
                assert_eq!(
                    flying.is_done(&ServerAtRef { g: game, lp: &*lp }),
                    Some(false)
                );
                let cod = game.res.mob_types().get("minecraft:cod").unwrap().clone();
                admit_mob(game, lp, 101, Mob::new(cod, 0.0), Vec3::new(3.5, 65.0, 7.5));
                let fish_entity = game.entity(lp, 101).unwrap();
                let fish = game.mob(lp, fish_entity).unwrap();
                assert!(!fish.move_to(&mut ServerAt { g: game, lp }, [9.5, 65.0, 7.5], 1.0));
                assert_eq!(fish.is_done(&ServerAtRef { g: game, lp: &*lp }), Some(true));
            });
        });
    }

    /// A refusal names its cause, so a mod tells an invalid number from a mob
    /// that is not there and from a path with nothing left to follow (#4443).
    #[test]
    #[ignore = "daily"]
    fn a_supplied_path_refusal_names_its_cause() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                admit_mob(game, lp, 99, Mob::new(kind, 0.0), Vec3::new(3.5, 65.0, 3.5));
                let entity = game.entity(lp, 99).unwrap();
                let mob = game.mob(lp, entity).unwrap();
                let node = |x: f64, y: f64, z: f64| PathNode { x, y, z };
                assert_eq!(
                    mob.move_to_path(
                        &mut ServerAt { g: game, lp },
                        vec![node(f64::NAN, 65.0, 3.5)],
                        1.0
                    ),
                    Err(MoveToPathError::NotFinite)
                );
                assert_eq!(
                    mob.move_to_path(&mut ServerAt { g: game, lp }, Vec::new(), 1.0),
                    Err(MoveToPathError::Empty),
                    "an empty path has no node left to follow"
                );
                assert_eq!(
                    mob.move_to_path(
                        &mut ServerAt { g: game, lp },
                        vec![node(3.5, 65.0, 3.5), node(4.5, 65.0, 3.5)],
                        1.0
                    ),
                    Ok(()),
                    "a path the navigation took answers Ok"
                );
                assert_eq!(mob.is_done(&ServerAtRef { g: game, lp: &*lp }), Some(false));
                let stale = MobRef::new(EntityRef::new(
                    WorldEpoch::new(entity.epoch().get() + 1),
                    EntityId::new(99).unwrap(),
                    Incarnation::ENTITY,
                ));
                assert_eq!(
                    stale.move_to_path(
                        &mut ServerAt { g: game, lp },
                        vec![node(3.5, 65.0, 3.5)],
                        1.0
                    ),
                    Err(MoveToPathError::Unavailable)
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn navigation_speed_is_the_paths_speed_modifier() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                admit_mob(game, lp, 99, Mob::new(kind, 0.0), Vec3::new(3.5, 65.0, 3.5));
                let entity = game.entity(lp, 99).unwrap();
                let mob = game.mob(lp, entity).unwrap();
                // A fresh navigation has no path, so no speed was set for one.
                assert_eq!(
                    mob.navigation_speed(&ServerAtRef { g: game, lp: &*lp }),
                    Some(0.0)
                );
                assert!(mob.set_navigation_speed(&mut ServerAt { g: game, lp }, 1.25));
                assert_eq!(
                    mob.navigation_speed(&ServerAtRef { g: game, lp: &*lp }),
                    Some(1.25)
                );
                assert_eq!(mob_body(lp, 99).ai.nav.speed_modifier, 1.25);
                assert!(!mob.set_navigation_speed(&mut ServerAt { g: game, lp }, f64::NAN));
                assert_eq!(mob_body(lp, 99).ai.nav.speed_modifier, 1.25);
                // Not the movement-speed attribute.
                let synced = sunrise_sim::mobs::mob_synced_ref(
                    &lp.common.lv.store,
                    entity_key(lp, 99).unwrap(),
                )
                .unwrap();
                let attribute = mob_body(lp, 99).movement_speed(synced);
                assert_ne!(attribute, 1.25);
                let stale = MobRef::new(EntityRef::new(
                    WorldEpoch::new(entity.epoch().get() + 1),
                    EntityId::new(99).unwrap(),
                    Incarnation::ENTITY,
                ));
                assert_eq!(
                    stale.navigation_speed(&ServerAtRef { g: game, lp: &*lp }),
                    None
                );
                assert!(!stale.set_navigation_speed(&mut ServerAt { g: game, lp }, 1.0));
                assert_eq!(mob_body(lp, 99).ai.nav.speed_modifier, 1.25);
            });
        });
    }
}
