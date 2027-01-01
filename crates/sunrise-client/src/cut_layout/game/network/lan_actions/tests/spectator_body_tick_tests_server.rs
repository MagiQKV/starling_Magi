use crate::game::lan_actions::tick::spectator_body_tick_tests::give_luck;
use crate::game::lan_actions::tick::spectator_body_tick_tests::luck_left;
use crate::game::lan_actions::tick::spectator_body_tick_tests::pearl_left;
use crate::game::lan_actions::tick::spectator_body_tick_tests::placed;
use crate::game::lan_actions::tick::spectator_body_tick_tests::seed_at;
use crate::game::lan_actions::tick::spectator_body_tick_tests::set_mode;
use mod_api::HostSide;
use std::sync::Arc;
use sunrise_core::game_mode::GameMode;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_gameplay::game::server_side::native_item_places::tests::open_to_lan;
use sunrise_level::chunk::Chunk;
use sunrise_sim::motion::PlayerMotion;

#[test]
#[ignore = "daily"]
fn leftover_sleep_countdown_waits_at_the_unloaded_edge_then_resumes() {
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.server
                    .session
                    .install_fixture_root(lp.lv.save.0.root.clone());
                open_to_lan(game, lp);
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let mut loaded = placed(1);
                let mut edge = placed(2);
                for (g, x) in [(&mut loaded, 8.5), (&mut edge, 15.5)] {
                    g.player = sunrise_sim::lan::PlayerSlab::allocate(
                        &mut game.server.players,
                        sunrise_sim::lan::ActorIdentity {
                            conn: g.conn,
                            uuid: g.uuid,
                            entity_id: g.entity_id,
                            fake: g.is_fake(),
                            name: g.name.as_str().into(),
                        },
                    )
                    .unwrap();
                    let mut mode = game.server.players.get_mut(g.player).unwrap().mode_parts();
                    mode.set_mode(GameMode::Spectator);
                    *mode.sleep_timer = 105;
                    assert!(mode.sleeping.is_none());
                    game.server
                        .players
                        .get_mut(g.player)
                        .unwrap()
                        .body_parts()
                        .seed([x, 64.0, 8.5]);
                }
                let server = &mut game.server;
                server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .extend([loaded, edge], &mut server.players);
                game.tick_guests(lp);
                let timers = |game: &sunrise_gameplay::game::ServerGame<'_>| -> Vec<i32> {
                    let host = game.server.lan.as_ref().unwrap();
                    host.hub
                        .guests
                        .iter()
                        .map(|g| {
                            game.server
                                .players
                                .get(g.player)
                                .unwrap()
                                .mode_view()
                                .sleep_timer
                        })
                        .collect()
                };
                assert_eq!(timers(game), [106, 105]);
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((1, 0), Arc::new(Chunk::empty(1, 0)));
                game.tick_guests(lp);
                assert_eq!(timers(game), [107, 106]);
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn pre_teleport_to_unloaded_edge_keeps_the_resolved_body_tick() {
    struct Move;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Move {
        fn player_tick_pre(&self, host: HostSide<'_>, event: &mut mod_api::PlayerTickPreEvent) {
            let HostSide::Server(host) = host else {
                panic!("server fixture");
            };
            let body = event.player.body(host).unwrap().entity();
            assert!(body.teleport_to(host, [15.5, 64.0, 8.5], None));
        }
    }
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new("move", Box::new(Move))].into(),
        || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    game.server
                        .session
                        .install_fixture_root(lp.lv.save.0.root.clone());
                    open_to_lan(game, lp);
                    // The teleport's target is lit land (an in-level `tp` to land not lit yet holds the
                    // player and skips its body, #15727), yet chunk 1 is not loaded for the edge test.
                    for x in -2..=2 {
                        for z in -2..=2 {
                            lp.lv
                                .streaming
                                .insert_remote(&mut lp.common.lv.world, Chunk::empty(x, z));
                        }
                    }
                    lp.common.lv.world.chunks.remove(&(1, 0));
                    assert!(!lp.common.lv.world.chunks.contains_key(&(1, 0)));
                    let watcher = placed(1);
                    let mut motion = PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5));
                    motion.spectator = true;
                    motion.local_spectator = true;
                    motion.health.food.exhaustion = 5.0;
                    crate::cut_layout::game::server_side::native_entity_refs::tests::push_guest(
                        game, watcher,
                    );
                    set_mode(game, 1, GameMode::Spectator);
                    seed_at(game, 1, 8.5);
                    give_luck(game, 1);
                    let record = game
                        .server
                        .players
                        .by_conn_mut(game.server.lan.as_ref().unwrap(), 1)
                        .unwrap();
                    record.server.data.persistent = Some(sunrise_core::nbt::Tag::compound([(
                        "ShoulderEntityLeft",
                        sunrise_core::nbt::Tag::compound([
                            (
                                "id",
                                sunrise_core::nbt::Tag::String("minecraft:parrot".into()),
                            ),
                            ("Silent", sunrise_core::nbt::Tag::Byte(1)),
                        ]),
                    )]));
                    record.body_parts().body.install(|_| Box::new(motion));
                    record
                        .common
                        .cooldowns
                        .add("minecraft:ender_pearl".into(), 5);
                    game.tick_guests(lp);
                    let host = game.server.lan.as_ref().unwrap();
                    let watcher = host.hub.guest(1).unwrap();
                    let record = game.server.players.by_conn(host, 1).unwrap();
                    assert_eq!(record.body_view().body.position(), [15.5, 64.0, 8.5]);
                    let read =
                        sunrise_sim::lan::GuestRead::of(watcher, &game.server.players).unwrap();
                    assert!(
                        !game.guest_body_ticks(lp, read),
                        "a fresh decision would skip the body"
                    );
                    assert_eq!(luck_left(game), [99]);
                    assert_eq!(pearl_left(game), [4]);
                    assert_eq!(
                        record
                            .body_view()
                            .body
                            .motion()
                            .unwrap()
                            .health
                            .food
                            .exhaustion,
                        1.0
                    );
                    assert!(
                        record
                            .server
                            .data
                            .persistent
                            .as_ref()
                            .unwrap()
                            .get("ShoulderEntityLeft")
                            .is_none()
                    );
                    game.tick_guests(lp);
                    let host = game.server.lan.as_ref().unwrap();
                    let record = game.server.players.by_conn(host, 1).unwrap();
                    assert_eq!(luck_left(game), [99]);
                    assert_eq!(pearl_left(game), [4]);
                    assert_eq!(
                        record
                            .body_view()
                            .body
                            .motion()
                            .unwrap()
                            .health
                            .food
                            .exhaustion,
                        1.0
                    );
                });
            });
        },
    );
}
