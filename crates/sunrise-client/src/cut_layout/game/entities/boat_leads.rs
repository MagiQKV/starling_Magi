#![cfg(test)]
use sunrise_core::geometry::Vec3;
use sunrise_core::nbt::Tag;
use sunrise_gameplay::game::server_side::boat_leads::Held;
use sunrise_gameplay_common::game::boats_common::{Boat, boat_keys};
use sunrise_sim::mobs::leash::{Holder, Pending};
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;
#[cfg(test)]
pub(crate) mod tests {

    use super::*;
    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;

    #[test]
    #[ignore = "daily"]
    fn command_view_uses_live_and_pending_boat_leashes_not_raw_tags() {
        use sunrise_gameplay_common::game::commands_common::Target;
        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let (id, uuid, actual_holder, unknown) =
                    (1, [326, 1, 0, 1], [326, 2, 0, 1], [111, 222, 333, 444]);
                let base = EntityBase::new(
                    mod_api::EntityId::new(id).unwrap(),
                    boat_keys("oak").unwrap()[0],
                    uuid,
                    Vec3::new(6.5, 100.0, 4.5),
                    DEFAULT_MAX_AIR,
                );
                let boat_key = game.admit_new_boat(
                    lp,
                    base,
                    ColdBase::new(),
                    Boat::new("oak".into(), Vec3::new(6.5, 100.0, 4.5), 0.0),
                );
                game.level.player_uuid = Some([326, 3, 0, 1]);
                let read =
                    |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                     lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                        game.command_target_nbt(lp, Target::Boat(id)).unwrap()
                    };
                assert!(game.common.persist_raw(&lp.common, id).is_none());
                assert_eq!(
                    read(game, lp).get("UUID"),
                    Some(&Tag::IntArray(uuid.to_vec()))
                );
                assert!(read(game, lp).get("leash").is_none());
                lp.common.lv.bodies.boats.get_mut(boat_key).unwrap().leash = Some(Holder::Player);
                lp.common
                    .lv
                    .bodies
                    .boats
                    .get_mut(boat_key)
                    .unwrap()
                    .leash_player = Some(actual_holder);
                let expected = Tag::compound([("UUID", Tag::IntArray(actual_holder.to_vec()))]);
                assert_eq!(read(game, lp).get("leash"), Some(&expected));
                assert_eq!(read(game, lp).get("leash"), Some(&expected));
                let delayed = Tag::compound([("UUID", Tag::IntArray(unknown.to_vec()))]);
                game.replace_persist_raw(lp, id, Some(Tag::compound([("leash", delayed.clone())])));
                assert_eq!(read(game, lp).get("leash"), Some(&expected));
                lp.common.lv.bodies.boats.get_mut(boat_key).unwrap().leash = None;
                lp.common
                    .lv
                    .bodies
                    .boats
                    .get_mut(boat_key)
                    .unwrap()
                    .leash_player = None;
                lp.common
                    .lv
                    .bodies
                    .boats
                    .get_mut(boat_key)
                    .unwrap()
                    .leash_pending = Some(Pending::Uuid(unknown));
                assert_eq!(read(game, lp).get("leash"), Some(&delayed));
                lp.common
                    .lv
                    .bodies
                    .boats
                    .get_mut(boat_key)
                    .unwrap()
                    .leash_pending = None;
                assert!(read(game, lp).get("leash").is_none());
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn non_guest_holder_branches_keep_their_existing_velocity_sources() {
        let mut resources = None;
        let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            game.build_registries();
            game.set_allow_commands(true);
            assert!(game.run_command(lp, "summon oak_boat 6.5 100 4.5 {UUID:[I;327,1,0,1]}"));
            let boat_key = lp
                .common
                .lv
                .bodies
                .boats
                .iter()
                .next()
                .map(|(key, _)| key)
                .unwrap();
            let id = lp.common.lv.store.base(boat_key).unwrap().id.get();
            let expected = Vec3::new(0.25, -0.125, 0.5);
            game.entity(lp, id)
                .unwrap()
                .set_delta_movement(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    [0.25, -0.125, 0.5],
                )
                .unwrap();
            let Held::At(state, quad) = game.boat_holder(lp, Holder::Boat(id), None) else {
                panic!("actual boat holder must resolve");
            };
            assert_eq!(state.velocity, expected);
            assert!(!quad);
            assert!(game.run_command(lp, "summon pig 4.5 100 4.5 {UUID:[I;327,2,0,1],NoAI:1b}"));
            let mob_key = lp
                .common
                .lv
                .bodies
                .mobs
                .iter()
                .next()
                .map(|(key, _)| key)
                .unwrap();
            let id = lp.common.lv.store.base(mob_key).unwrap().id.get();
            let expected = Vec3::new(-0.5, 0.25, 0.125);
            game.entity(lp, id)
                .unwrap()
                .set_delta_movement(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    [-0.5, 0.25, 0.125],
                )
                .unwrap();
            let Held::At(state, quad) = game.boat_holder(lp, Holder::Mob(id), None) else {
                panic!("actual mob holder must resolve");
            };
            assert_eq!(state.velocity, expected);
            assert!(!quad);
            assert!(matches!(
                game.boat_holder(lp, Holder::Player, Some([327, 3, 0, 1])),
                Held::Gone
            ));
            assert!(matches!(
                game.boat_holder(lp, Holder::Boat(u32::MAX), None),
                Held::Gone
            ));
            assert!(matches!(
                game.boat_holder(lp, Holder::Knot([0, 100, 0]), None),
                Held::Gone
            ));
        });
    }
}
