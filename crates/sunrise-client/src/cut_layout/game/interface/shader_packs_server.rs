#![cfg(test)]
#[cfg(test)]
pub(crate) mod player_status_tests {
    #[cfg(feature = "client")]
    use crate::game::client_side::shader_packs::player_status_tests::{
        rain_on_the_player, stand_player,
    };
    #[cfg(feature = "client")]
    use sunrise_gameplay_common::game_side;
    #[cfg(feature = "client")]
    use sunrise_level::effects::EffectInstance;
    #[cfg(feature = "client")]
    use sunrise_sim::motion::MotionWorld;

    /// The player booleans only custom uniforms read follow the window's player (spec 3.4):
    /// `LivingEntity.isAlive`, `Entity.isCurrentlyGlowing` (the Glowing effect fallback),
    /// `Entity.isInLava` and `Entity.isInWaterOrRain`.
    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn pack_status_follows_the_player() {
        sunrise_client_gameplay::game::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp2| {
                stand_player(game, &mut lp2.common);

                let status = game.pack_player_status(lp2);
                assert!(status.alive);
                assert!(!status.glowing && !status.in_lava && !status.ridden && !status.wet);

                // Rain over the player's open plains column, and none once it stops.
                rain_on_the_player(game, &mut lp2.common, true);
                assert!(game.pack_player_status(lp2).wet, "rain");
                rain_on_the_player(game, &mut lp2.common, false);
                assert!(!game.pack_player_status(lp2).wet);
                lp2.common
                    .pl
                    .player
                    .as_mut()
                    .unwrap()
                    .fluids
                    .was_touching_water = true;
                assert!(game.pack_player_status(lp2).wet, "water");
                lp2.common
                    .pl
                    .player
                    .as_mut()
                    .unwrap()
                    .fluids
                    .was_touching_water = false;

                lp2.common
                    .pl
                    .potion_effects
                    .add(EffectInstance::new("glowing", 200, 0));
                assert!(game.pack_player_status(lp2).glowing);

                let lava = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:lava")
                    .unwrap();
                assert!(lp2.common.lv.world.set_stored(0, 64, 0, lava));
                let meta = game.client_side_meta(&lp2.common, &lp2.pl);
                let side = game_side!(lp2;
                    game.common,
                    meta,
                    sunrise_gameplay_common::game::side_ops::tables::SideOps::side_level_features(
                        &game.client,
                        game.common.level.enabled_features.as_arc(),
                    ),
                    sunrise_gameplay_common::game::side_ops::tables::SideOps::side_game_tag_items(
                        &game.client,
                        &game.common.res,
                    )
                );
                let damage_tags = sunrise_entity_data::damage::test_generation(&[]);
                let mut world = MotionWorld {
                    side: &side,
                    entities: &[],
                    player: lp2.common.pl.player.as_mut().unwrap(),
                    scene: &mut lp2.common.lv.world,
                    assets: &game.common.pack.assets,
                    collision_binding: game.common.collision,
                    resources: game.common.motion,
                    game_time: game.common.level_data.game_time,
                    health_rules: game.common.level_data.health_rules,
                    health: &game.common.health_resources,
                    tag_items: None,
                    damage_tags: &damage_tags,
                    loop_context: &game.common.loop_context,
                    damage_hooks: &game.common.damage_hooks,
                    block_registries: None,
                };
                world.fluid_base_tick().unwrap();
                assert!(game.pack_player_status(lp2).in_lava);

                lp2.common
                    .pl
                    .player
                    .as_mut()
                    .unwrap()
                    .set_health(0.0, false)
                    .unwrap();
                assert!(!game.pack_player_status(lp2).alive);
            });
        });
    }
}
