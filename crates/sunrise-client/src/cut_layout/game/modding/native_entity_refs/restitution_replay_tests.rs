#![cfg(test)]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::side_ops::world::WorldSideGameExt as _;
use sunrise_gameplay_common::game_side;
use sunrise_sim::motion::{MotionWorld, PlayerMotion};

#[test]
#[ignore = "daily"]
fn replayed_landing_reads_restitution_again_and_moves_identically() {
    struct Glass(Arc<AtomicUsize>);
    #[mod_api::sunrise_part]
    impl mod_api::BlockPart for Glass {
        fn bounce_restitution(
            &self,
            _: mod_api::LevelSide<'_>,
            event: &mut mod_api::BounceRestitutionEvent<'_>,
        ) {
            self.0.fetch_add(1, Ordering::Relaxed);
            event.factor = 0.5;
        }
    }
    struct Mod(Arc<AtomicUsize>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Mod {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            let glass = r.block_key("minecraft:glass");
            r.block_part(glass, Glass(self.0.clone()));
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "restitution-replay",
        Box::new(Mod(calls.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods.clone(), || {
        mod_platform::__private::part_tests::install_parts_fixture(&mods).unwrap();
        sunrise_gameplay_common::game::native_hooks::install_block_contact_hooks();
        super::tests::with_game(|game| {
            game.with_turn(|game, lp2| {
                lp2.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                let glass = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:glass")
                    .unwrap();
                lp2.common.lv.world.set(3, 64, 5, glass).unwrap();
                let mut run = |replay| {
                    let mut player = PlayerMotion::new(game.motion, Vec3::new(3.5, 65.25, 5.5));
                    player.velocity.y = -1.0;
                    let meta = game.side_game_side_meta(&lp2.common, &lp2.pl);
                    let side = game_side!(lp2;
                        game.common,
                        meta,
                        game.common.level.enabled_features.as_arc(),
                        meta.session_lock.then(|| game.common.res.items())
                    );
                    let damage_tags = sunrise_entity_data::damage::test_generation(&[]);
                    let mut world = MotionWorld {
                        side: &side,
                        entities: &[],
                        player: &mut player,
                        scene: &mut lp2.common.lv.world,
                        assets: &game.common.pack.assets,
                        collision_binding: game.common.collision,
                        resources: game.common.motion,
                        game_time: game.common.level_data.game_time,
                        health_rules: game.common.level_data.health_rules,
                        health: &game.common.health_resources,
                        loop_context: &game.common.loop_context,
                        damage_hooks: &game.common.damage_hooks,
                        tag_items: Some(game.common.res.items()),
                        damage_tags: &damage_tags,
                        block_registries: Some(&game.common.pack.block_registries),
                    };
                    if replay {
                        world.replayed_tick(Default::default(), false).unwrap();
                    } else {
                        world
                            .controlled_simulation_tick(Default::default())
                            .unwrap();
                    }
                    (player.position, player.velocity.y)
                };
                let first = run(false);
                assert_eq!(calls.load(Ordering::Relaxed), 1);
                let replay = run(true);
                assert_eq!(first, replay);
                assert_eq!(first.0, Vec3::new(3.5, 65.0, 5.5));
                // The collision uses 1/4 of the tick: (1 + 0.25 * 0.08) *
                // (1 + 0.25 * (0.98f32 - 1)) * 0.5, then gravity 0.08 and drag 0.98f32.
                assert_eq!(first.1, 0.41890101053619394);
                assert_eq!(calls.load(Ordering::Relaxed), 2);
            });
        });
    });
}
