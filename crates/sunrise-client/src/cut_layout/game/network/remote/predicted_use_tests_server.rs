#![cfg(feature = "client")]
use super::*;
use crate::game::remote::interaction_event_tests::predicted_use_tests::*;

#[cfg(feature = "client")]
pub(crate) fn matrix(mods: mod_api::Mods) {
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        let base = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
        let root =
            sunrise_gameplay_common::game::mods::content_root(&base, &Default::default()).unwrap();
        with_interaction_client_game_at(root.prepared().to_owned(), |game, lp| {
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            let air = game.res.facts().air;
            // Literal packet [UseItemOn, UseItem, Interact], placement and swing outcomes.
            for path in 1..=4 {
                for (answer, consumes, success_swing) in [
                    (1, true, 1),
                    (2, true, 0),
                    (3, true, 0),
                    (4, false, 0),
                    (5, false, 0),
                    (6, false, 0),
                ] {
                    for server_only in [false, true] {
                        game.set_local_mode(lp, sunrise_command::args::GameMode::Survival);
                        lp.common.pl.inventory[lp.common.pl.selected] =
                            Some(ItemStack::new("minecraft:paper", 1));
                        let target_state = if path >= 3 { air } else { stone };
                        lp.common.lv.world.set(0, 64, 0, target_state).unwrap();
                        lp.common.pl.offhand = Some(ItemStack::new("minecraft:torch", 2));
                        lp.common.lv.world.set(0, 65, 0, air).unwrap();
                        game.set_test_forced_hit((path == 1).then(hit));
                        game.side_release_tick_targets();
                        lp.common.lv.bodies.mobs = Default::default();
                        game.clear_device_keys();
                        lp.common.pl.yaw = 0.0;
                        lp.common.pl.pitch = 0.0;
                        let player_z = if path >= 3 { 0.5 } else { 3.5 };
                        lp.common.pl.player.set_live(PlayerMotion::new(
                            game.motion,
                            Vec3::new(0.5, 64.0, player_z),
                        ));
                        if path >= 3 {
                            game.spawn_entity(
                                lp,
                                42,
                                "minecraft:zombie",
                                [0.5, 64.0, 2.5],
                                [0.0; 3],
                            );
                        }
                        game.refresh_client_pick(lp, 1.0);
                        lp.common.pl.swing = Default::default();
                        fixture::begin(path, answer, server_only);
                        let swings = lp.common.pl.swings_started;
                        sunrise_client::interaction_input::use_on_target(
                            &mut sunrise_client_gameplay::game::client_side::remote_client::RemoteUseWorld(
                                game,
                                mod_api::InteractionAttempt::Press,
                                lp,
                            ),
                            path >= 3,
                        );
                        let stops = !server_only && (consumes || (path == 1 && answer == 4));
                        let packets = match (path, stops) {
                            (1, true) => [1, 0, 0],
                            (1, false) => [2, 1, 0],
                            (2, true) => [0, 1, 0],
                            (2, false) => [0, 2, 0],
                            (_, true) => [0, 0, 1],
                            (_, false) => [0, 2, 2],
                        };
                        assert_eq!(
                            fixture::finish(),
                            packets,
                            "path={path} answer={answer} server_only={server_only}"
                        );
                        let placed = path == 1 && !stops;
                        assert_eq!(lp.common.lv.world.block(0, 65, 0) != air, placed);
                        if placed {
                            assert_eq!(&*game.block_name(lp, [0, 65, 0]), "minecraft:torch");
                        }
                        assert_eq!(
                            lp.common.pl.offhand.as_ref().unwrap().count,
                            if placed { 1 } else { 2 }
                        );
                        assert_eq!(
                            lp.common.pl.inventory[lp.common.pl.selected]
                                .as_ref()
                                .unwrap()
                                .count,
                            1
                        );
                        assert_eq!(lp.common.lv.world.block(0, 64, 0), target_state);
                        assert!(lp.common.lv.bodies.mobs.iter().all(|(key, _)| {
                            lp.common
                                .lv
                                .store
                                .base(key)
                                .is_some_and(|base| !base.is_removed())
                                && sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                                    .is_some_and(|synced| synced.alive())
                        }));
                        assert_eq!(
                            lp.common.pl.swings_started - swings,
                            if server_only {
                                u32::from(placed)
                            } else if consumes {
                                success_swing
                            } else {
                                u32::from(placed)
                            }
                        );
                    }
                }
            }
        });
    });
}

use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;
