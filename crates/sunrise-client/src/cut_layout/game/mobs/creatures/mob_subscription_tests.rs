#[test]
#[ignore = "daily"]
fn empty_mod_never_defers_taming_or_block_destruction() {
    use mod_api::{self, Hooks};
    struct Empty;
    #[mod_api::__subscriptions]
    impl Hooks for Empty {}
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("empty", Box::new(Empty))].into();
    mod_platform::testing::with_mods(mods, || {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let at = sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp,
                };
                let world = at.mob_world_base(&[]);
                assert!(!world.asks_animal_tame && !world.asks_living_destroy_block);
                let mut cancel = false;
                game.native_animal_tame(lp, 1, 1, 2, "minecraft:horse", &mut cancel);
                game.native_living_destroy_block(
                    lp,
                    2,
                    "minecraft:ravager",
                    [0; 3],
                    lp.common.lv.world.air,
                    &mut cancel,
                );
                let at = sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp,
                };
                let world = at.mob_world_base(&[]);
                assert!(!world.asks_animal_tame && !world.asks_living_destroy_block);
                assert!(!cancel);
            });
        });
    });
}
