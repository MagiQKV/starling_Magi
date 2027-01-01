use sunrise_gameplay_common::game::creatures::{Mob, Vec3};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};
/// `Turtle.TurtleBreedGoal.breed` overrides `Animal.breed`, so a bred turtle
/// never runs `finalizeSpawnChildFromBreeding`'s heart burst (entity event
/// 18); `Frog.spawnChildFromBreeding` still does.
#[test]
#[ignore = "daily"]
fn a_bred_turtle_posts_no_heart_burst_but_a_bred_frog_does() {
    let mut resources = None;
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.start_audio_capture();
        for (kind_id, hearts) in [("minecraft:turtle", 0), ("minecraft:frog", 1)] {
            let kind = game.res.mob_types().get(kind_id).unwrap().clone();
            for (id, x) in [(1, 8.5), (2, 9.5)] {
                let base = EntityBase::new(
                    mod_api::EntityId::new(id).unwrap(),
                    kind.type_key,
                    [0, 0, 0, id as i32],
                    Vec3::new(x, 64.0, 8.5),
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, base, ColdBase::new(), Mob::new(kind.clone(), 0.0));
            }
            lp.lv.lan_queues.entity_events.clear();
            game.breed(
                lp,
                1,
                2,
                None,
                None,
                None,
                sunrise_sim::mobs::BreedExperience::Deferred,
                true,
            );
            let burst = lp
                .lv
                .lan_queues
                .entity_events
                .iter()
                .filter(|(id, event)| *id == 1 && *event == 18)
                .count();
            assert_eq!(
                burst, hearts,
                "{kind_id} heartbeat events: {:?}",
                lp.lv.lan_queues.entity_events
            );
            lp.common.lv.bodies.mobs = Default::default();
            lp.common.lv.bodies.orbs = Default::default();
        }
    })
}
