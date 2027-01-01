use super::previous_tests::add_entity;
use crate::game::client_side::native_client_session::tests::logged_client;
use crate::game::client_side::native_entity_refs::tests::with_client_game;
use sunrise_core::geometry::Vec3;
use sunrise_level::chunk::Chunk;

/// A driven mount that walks into a grown sweet berry bush is slowed by it, and the client's prediction never takes the prick's damage: the server decides that.
#[test]
#[ignore = "daily"]
fn a_driven_mount_is_slowed_by_a_bush_and_its_prediction_takes_no_damage() {
    mod_platform::testing::with_mods(Default::default(), || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let _server = logged_client(game, lp);
                game.client
                    .streaming
                    .insert_remote(&mut lp.common.lv.world, Chunk::empty(0, 0));
                game.client.remote.as_mut().unwrap().tag_generation = Some(std::sync::Arc::new(
                    sunrise_game_data::tags::TagGeneration::bind_with_rows(
                        std::iter::empty(),
                        &sunrise_game_data::tags::TagSources::default(),
                    ),
                ));
                let registry = game.pack.assets.registry;
                let bush = registry
                    .resolve(&sunrise_world::chunk::BlockState {
                        name: "minecraft:sweet_berry_bush".to_owned(),
                        properties: [("age".to_owned(), "3".to_owned())].into_iter().collect(),
                    })
                    .unwrap();
                lp.common.lv.world.set(2, 64, 2, bush).unwrap();
                let key = add_entity(game, lp, 651, "minecraft:zombie");
                let mut edit = game.client.replica_store.edit();
                if let Some((mut live, _)) = edit.turn_view(key) {
                    live.set_velocity(Vec3::new(-0.2, 0.0, 0.0));
                }
                edit.commit();
                let health = |game: &crate::game::ClientGame<'_>| {
                    let base = game.client.replica_store.view().base(key).copied().unwrap();
                    let synced = game
                        .client
                        .replica_store
                        .cold(key)
                        .zip(game.client.replica_store.body(key))
                        .and_then(|(cold, body)| {
                            sunrise_sim::mobs::MobSyncedWork::lend(&base, cold, body)
                        })
                        .unwrap();
                    synced.read().health()
                };
                let before = health(game);
                game.drive_mount(lp, key, sunrise_sim::sprint::Keys::default(), 0.0);
                let mount = lp.common.lv.bodies.mobs.get(key).unwrap();
                assert_eq!(
                    mount.stuck_multiplier,
                    Vec3::new(f64::from(0.8_f32), 0.75, f64::from(0.8_f32)),
                    "the bush holds the mount"
                );
                assert_eq!(health(game), before, "the prediction takes no damage");
            })
        });
    });
}
