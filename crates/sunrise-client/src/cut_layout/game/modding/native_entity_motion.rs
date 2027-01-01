#![cfg(test)]
#[cfg(test)]
pub(crate) mod tests {

    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;

    use sunrise_core::geometry::Vec3;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    };

    fn entity_key(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<sunrise_sim::store::key::EntityKey> {
        lp.common
            .lv
            .store
            .by_id(mod_api::EntityId::new(id)?)?
            .entity_key()
    }

    #[test]
    #[ignore = "daily"]
    fn reset_fall_distance_forgets_a_fall_for_mobs_carts_and_players() {
        use sunrise_gameplay_common::game::minecarts::{CartKind, Minecart};
        use sunrise_sim::mobs::Mob;
        fn fake_fall<'a>(game: &'a mut sunrise_gameplay::game::ServerGame<'_>) -> &'a mut f64 {
            let server = &mut game.server;
            let host = server.lan.as_mut().unwrap();
            let conn = host.hub.guests.iter().find(|g| g.uuid == 2).unwrap().conn;
            &mut host
                .hub
                .guests
                .motion_mut(conn, &mut server.players)
                .expect("a fake has a motion")
                .fall_distance
        }
        super::super::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| {
                sunrise_gameplay::game::server_side::bossbars::audience_tests::add_real_and_fake(
                    game, lp,
                );
                game.options.dedicated = Some(Vec::new());
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let zombie = Mob::new(kind, 0.0);
                let mut base = EntityBase::new(
                    mod_api::EntityId::new(40).unwrap(),
                    zombie.kind.type_key,
                    [0, 0, 0, 40],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                base.fall_distance = 12.0;
                game.admit_new_mob(lp, base, ColdBase::new(), zombie);
                let mut cart = Minecart::new(CartKind::Rideable, Vec3::ZERO);
                cart.fall_distance = 7.0;
                let base = EntityBase::new(
                    mod_api::EntityId::new(41).unwrap(),
                    mod_api::__private::resolved_entity_type_key("minecraft:minecart").unwrap(),
                    [0, 0, 0, 41],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_cart(lp, base, ColdBase::new(), cart);
                let (zombie, cart) = (game.entity(lp, 40).unwrap(), game.entity(lp, 41).unwrap());
                assert_eq!(game.entity_reset_fall_distance(lp, zombie), Ok(()));
                assert_eq!(game.entity_reset_fall_distance(lp, cart), Ok(()));
                assert_eq!(
                    lp.common
                        .lv
                        .store
                        .base(entity_key(lp, 40).unwrap())
                        .unwrap()
                        .fall_distance,
                    0.0
                );
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .carts
                        .get(entity_key(lp, 41).unwrap())
                        .unwrap()
                        .fall_distance,
                    0.0
                );
                // A player: the fake guest's own motion.
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let fake = game
                    .fake_player(lp, level, 2, "fake")
                    .unwrap()
                    .body(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp,
                    })
                    .unwrap()
                    .entity();
                *fake_fall(game) = 9.0;
                assert_eq!(game.entity_reset_fall_distance(lp, fake), Ok(()));
                assert_eq!(*fake_fall(game), 0.0);
                // An entity that is gone: stale.
                lp.common.lv.bodies.mobs = Default::default();
                assert_eq!(
                    game.entity_reset_fall_distance(lp, zombie),
                    Err(mod_api::MoveWriteError::Stale)
                );
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn only_a_mount_its_rider_controls_takes_the_riders_speed() {
        use sunrise_gameplay_common::game::commands_common::Target;
        use sunrise_sim::mobs::{Mob, equine::Rider};
        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                for (id, name) in [(30, "minecraft:horse"), (31, "minecraft:pig")] {
                    let kind = game.res.mob_types().get(name).unwrap().clone();
                    let mut m = Mob::new(kind, 0.0);
                    m.rider = Some(Rider::default());
                    let base = EntityBase::new(
                        mod_api::EntityId::new(id).unwrap(),
                        m.kind.type_key,
                        [0, 0, 0, id as i32],
                        Vec3::ZERO,
                        DEFAULT_MAX_AIR,
                    );
                    game.admit_new_mob(lp, base, ColdBase::new(), m);
                }
                // A horse being broken in, unsaddled: its own speed (AbstractHorse.java:962).
                assert!(!game.native_steered(lp, Target::Mob(30)));
                let horse = entity_key(lp, 30).unwrap();
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(horse)
                    .unwrap()
                    .extra
                    .set_saddled(true);
                assert!(game.native_steered(lp, Target::Mob(30)));
                // A saddled pig whose rider holds no stick (Pig.java:97-100).
                let pig = entity_key(lp, 31).unwrap();
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(pig)
                    .unwrap()
                    .extra
                    .set_saddled(true);
                assert!(!game.native_steered(lp, Target::Mob(31)));
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(pig)
                    .unwrap()
                    .rider
                    .as_mut()
                    .unwrap()
                    .steer = true;
                assert!(game.native_steered(lp, Target::Mob(31)));
            });
        });
    }
}
