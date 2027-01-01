use super::*;
use crate::mobs::world::with_prepared_test_world;

/// `Endermite.registerGoals` is the silverfish's family list without the stone tricks: a powder-snow climb, a stroll at 1.0 and a `HurtByTargetGoal` that alerts the others. The generic monster block an unlisted species gets has none of those (stroll 0.8, no alert).
#[test]
#[ignore = "daily"]
fn an_endermite_takes_the_hostile_goal_list() {
    with_prepared_test_world(&[], |_, types| {
        let m = Mob::new(
            std::sync::Arc::new(types.types["minecraft:endermite"].clone()),
            0.0,
        );
        assert_eq!(family(m.species()), Family::Hostile);
        assert!(
            m.ai.goals.has("ClimbOnTopOfPowderSnow"),
            "ClimbOnTopOfPowderSnowGoal"
        );
        assert!(m.ai.goals.has("Stroll"), "WaterAvoidingRandomStrollGoal");
        assert!(m.ai.targets.has("HurtByTarget"));
        assert!(m.ai.targets.has("NearestTarget"));
    });
}
