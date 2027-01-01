#![cfg(test)]
#[cfg(test)]
pub(crate) mod tests {

    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    };

    fn admit_mob(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        mob: sunrise_sim::mobs::Mob,
        at: sunrise_core::geometry::Vec3,
    ) {
        let base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(lp, base, ColdBase::new(), mob);
    }

    /// `Entity.addPassenger` appends a player when the first passenger is already one: this
    /// game's own player boarding after a guest and a pig sits third, not first.
    #[test]
    #[ignore = "daily"]
    fn the_own_player_boards_behind_a_guest_and_a_pig() {
        sunrise_gameplay::game::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                use sunrise_core::geometry::Vec3;
                use sunrise_sim::mobs::Mob;
                game.build_registries();
                lp.common
                    .pl
                    .player
                    .set_live(sunrise_sim::motion::PlayerMotion::new(
                        game.motion,
                        Vec3::new(8.5, 64.0, 8.5),
                    ));
                let ghast = game
                    .res
                    .mob_types()
                    .get("minecraft:happy_ghast")
                    .unwrap()
                    .clone();
                let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                let (vehicle, rider) = (90, 91);
                admit_mob(game, lp, vehicle, Mob::new(ghast, 0.0), Vec3::ZERO);
                let dimension = lp.common.lv.dim().id().to_owned();
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |g| g.dimension = dimension)
                    .unwrap();
                game.as_player(lp, 12, |game, lp| game.start_riding(lp, vehicle))
                    .expect("guest 12 takes a turn");
                admit_mob(game, lp, rider, Mob::new(pig, 0.0), Vec3::ZERO);
                assert!(game.try_mount_mob(lp, rider, vehicle));
                game.seat_mob(lp, rider);
                game.start_riding(lp, vehicle);
                let own = lp.common.pl.player.as_ref().unwrap().entity_id as u32;
                let aboard: Vec<u32> = game
                    .seated_passengers(lp, vehicle)
                    .into_iter()
                    .map(|(_, id, _)| id)
                    .collect();
                assert_eq!(aboard, vec![12, rider, own]);
            });
        });
    }
    /// `Entity.positionRider` picks the attachment by the passenger's index in `getPassengers`: the
    /// own player behind a guest and a pig sits in the third seat of a happy ghast, 1.7 south of it.
    #[test]
    #[ignore = "daily"]
    fn the_own_player_in_the_third_seat_of_a_happy_ghast_sits_there() {
        sunrise_gameplay::game::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                use sunrise_core::geometry::Vec3;
                use sunrise_sim::mobs::Mob;
                game.build_registries();
                lp.common
                    .pl
                    .player
                    .set_live(sunrise_sim::motion::PlayerMotion::new(
                        game.motion,
                        Vec3::new(8.5, 64.0, 8.5),
                    ));
                let ghast = game
                    .res
                    .mob_types()
                    .get("minecraft:happy_ghast")
                    .unwrap()
                    .clone();
                let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                let (vehicle, rider) = (90, 91);
                admit_mob(
                    game,
                    lp,
                    vehicle,
                    Mob::new(ghast, 0.0),
                    Vec3::new(8.5, 64.0, 8.5),
                );
                let dimension = lp.common.lv.dim().id().to_owned();
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |g| g.dimension = dimension)
                    .unwrap();
                game.as_player(lp, 12, |game, lp| game.start_riding(lp, vehicle))
                    .expect("guest 12 takes a turn");
                admit_mob(game, lp, rider, Mob::new(pig, 0.0), Vec3::ZERO);
                assert!(game.try_mount_mob(lp, rider, vehicle));
                game.seat_mob(lp, rider);
                game.start_riding(lp, vehicle);
                game.position_rider(lp);
                let at = lp.common.pl.player.as_ref().unwrap().position;
                assert_eq!(
                    (at.x, at.z),
                    (8.5, 8.5 - 1.7),
                    "the third seat, not the first"
                );
            });
        });
    }
}
