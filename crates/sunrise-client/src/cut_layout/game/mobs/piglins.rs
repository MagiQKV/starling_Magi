#![cfg(test)]
use sunrise_items::items::ItemStack;
use sunrise_sim::mobs::Species;
use sunrise_sim::store::key::EntityKey;

pub(crate) fn piglin_key(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> Option<EntityKey> {
    lp.common
        .lv
        .bodies
        .mobs
        .iter()
        .find(|(_, m)| m.species() == Species::Piglin)
        .map(|(key, _)| key)
}

#[cfg(test)]
pub(crate) mod tests {

    use super::*;
    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1;

    /// `PiglinAi.throwItemsTowardPos` swings the off hand once when it has
    /// something to throw, so barters leave the admiring hand (#12512).
    #[test]
    #[ignore = "daily"]
    fn a_throw_swings_the_off_hand_once() {
        let mut resources = None;
        let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            game.build_registries();
            game.set_allow_commands(true);
            assert!(game.run_command(
                lp,
                "summon piglin 8.5 80 8.5 {NoAI:1b,PersistenceRequired:1b}"
            ));
            let key = piglin_key(lp).expect("the summoned piglin");
            // An empty list has nothing to throw and leaves the body alone.
            game.piglin_throw_items(lp, key, Vec::new());
            assert!(!lp.common.lv.bodies.mobs.get(key).unwrap().ai.swinging);
            game.piglin_throw_items(lp, key, vec![ItemStack::new("minecraft:gold_ingot", 1)]);
            let m = lp.common.lv.bodies.mobs.get(key).unwrap();
            assert!(m.ai.swinging, "the throw starts a swing");
            // The off hand's arm: the right one only when the piglin is left-handed.
            assert_eq!(
                m.extra.swing_right_arm,
                Some(
                    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                        .unwrap()
                        .main_arm_left()
                ),
            );
            assert_eq!(m.swing_duration(), 6, "SwingAnimation.DEFAULT's ticks");
        });
    }
}
