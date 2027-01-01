//! The `mobs` command's `sitting` is `TamableAnimal.isInSittingPose`, the bit of
//! `DATA_FLAGS_ID` a server's client gets, not the saved order to sit only the server holds.
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_gameplay_common::game::creatures::CreaturesControlGameExt1 as _;

fn reported_sitting(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> serde_json::Value {
    game.control_mobs_at(lp, 4.0, Vec3::new(8.0, 65.0, 8.0))["near"][0]["sitting"].clone()
}

#[test]
#[ignore = "daily"]
fn the_mobs_command_reports_the_sitting_pose() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            let kind = game.res.mob_types().get("minecraft:wolf").unwrap().clone();
            let mut wolf = sunrise_sim::mobs::Mob::new(kind, 0.0);
            // A guest's copy: the pose bit came in the metadata; the order never does.
            wolf.extra.sitting = false;
            wolf.extra.sitting_pose = true;
            let base = sunrise_sim::store::base::EntityBase::new(
                mod_api::EntityId::new(5).unwrap(),
                wolf.kind.type_key,
                [0, 0, 0, 5],
                Vec3::new(8.0, 65.0, 8.0),
                sunrise_sim::store::base::DEFAULT_MAX_AIR,
            );
            let key = game.admit_new_mob(lp, base, sunrise_sim::store::cold::ColdBase::new(), wolf);
            assert_eq!(reported_sitting(game, lp), serde_json::json!(true));
            // Ordered to sit but not in the pose yet (in water, in the air): not drawn sitting.
            lp.common.lv.bodies.mobs.get_mut(key).unwrap().extra.sitting = true;
            lp.common
                .lv
                .bodies
                .mobs
                .get_mut(key)
                .unwrap()
                .extra
                .sitting_pose = false;
            assert_eq!(reported_sitting(game, lp), serde_json::json!(false));
        });
    });
}
