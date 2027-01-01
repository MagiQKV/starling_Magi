//! `ServerPlayer.doTick` runs `super.tick()` (Player.tick, where NeoForge
//! posts `PlayerTickEvent.Pre`/`Post`) only `if (!isSpectator() ||
//! !touchingUnloadedChunk())` (#4520).
use mod_api::HostSide;
use std::sync::{Arc, Mutex};
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_level::{chunk::Chunk, effects::EffectInstance};
use sunrise_sim::lan::guest::SPECTATOR;
use {
    sunrise_gameplay::game::server_side::native_item_places::tests::open_to_lan,
    sunrise_gameplay_common::game::server_side::native_item_places::tests::guest,
};

pub(crate) struct Log(pub(crate) Arc<Mutex<Vec<(&'static str, u128)>>>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for Log {
    fn player_tick_pre(&self, _: HostSide<'_>, event: &mut mod_api::PlayerTickPreEvent) {
        self.0.lock().unwrap().push(("pre", event.player.uuid()));
    }
    fn player_tick_post(&self, _: HostSide<'_>, event: &mut mod_api::PlayerTickPostEvent) {
        self.0.lock().unwrap().push(("post", event.player.uuid()));
    }
}

/// A loaded guest, UUID `conn + 122`; `seed_at` stands its record.
pub(crate) fn placed(conn: u32) -> sunrise_sim::lan::guest::Guest {
    let mut g = guest(conn);
    g.loaded = true;
    g
}

/// Sets the game mode of the record of connection `conn`.
pub(crate) fn set_mode(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    conn: u32,
    mode: sunrise_core::game_mode::GameMode,
) {
    game.server
        .players
        .by_conn_mut(game.server.lan.as_ref().unwrap(), conn)
        .unwrap()
        .mode_parts()
        .set_mode(mode);
}

/// Gives the record of connection `conn` 100 ticks of luck.
pub(crate) fn give_luck(game: &mut sunrise_gameplay::game::ServerGame<'_>, conn: u32) {
    game.server
        .players
        .by_conn_mut(game.server.lan.as_ref().unwrap(), conn)
        .unwrap()
        .common
        .potion_effects
        .add(EffectInstance::new("luck", 100, 0));
}

/// Puts the record of connection `conn` at `x` in chunk row z = 0.
pub(crate) fn seed_at(game: &mut sunrise_gameplay::game::ServerGame<'_>, conn: u32, x: f64) {
    game.server
        .players
        .by_conn_mut(game.server.lan.as_ref().unwrap(), conn)
        .unwrap()
        .body_parts()
        .seed([x, 64.0, 8.5]);
}

pub(crate) fn luck_left(game: &sunrise_gameplay::game::ServerGame<'_>) -> Vec<i32> {
    let host = game.server.lan.as_ref().unwrap();
    host.hub
        .guests
        .iter()
        .map(|g| {
            game.server
                .players
                .get(g.player)
                .unwrap()
                .common
                .potion_effects
                .get("luck")
                .unwrap()
                .duration
        })
        .collect()
}

/// Each guest's ender pearl cooldown, in ticks left.
pub(crate) fn pearl_left(game: &sunrise_gameplay::game::ServerGame<'_>) -> Vec<i32> {
    let host = game.server.lan.as_ref().unwrap();
    host.hub
        .guests
        .iter()
        .map(|g| {
            game.server
                .players
                .by_conn(host, g.conn)
                .unwrap()
                .common
                .cooldowns
                .remaining()
                .find(|(group, _)| &***group == "minecraft:ender_pearl")
                .unwrap()
                .1
        })
        .collect()
}

#[test]
#[ignore = "daily"]
fn a_spectator_touching_an_unloaded_chunk_skips_its_tick_and_its_hooks() {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![mod_api::ModEntry::new(
        "log",
        Box::new(Log(Arc::clone(&heard))),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                open_to_lan(game, lp);
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                assert!(!lp.common.lv.world.chunks.contains_key(&(1, 0)));
                // Box half-width 0.3, inflated by 1: x 7.2..9.8 stays in chunk 0,
                // while x 14.2..16.8 (Mth.ceil 17) reaches chunk 1.
                let survivor = placed(1);
                let watcher = placed(2);
                let edge = placed(3);
                // A survival player touching the same unloaded chunk still ticks.
                let survivor_at_edge = placed(4);
                for guest in [survivor, watcher, edge, survivor_at_edge] {
                    crate::cut_layout::game::server_side::native_entity_refs::tests::push_guest(
                        game, guest,
                    );
                }
                for (conn, x) in [(1, 8.5), (2, 8.5), (3, 15.5), (4, 15.5)] {
                    seed_at(game, conn, x);
                }
                for conn in [2, 3] {
                    set_mode(game, conn, sunrise_core::game_mode::GameMode::Spectator);
                }
                for conn in 1..=4 {
                    give_luck(game, conn);
                    game.server
                        .players
                        .by_conn_mut(game.server.lan.as_ref().unwrap(), conn)
                        .unwrap()
                        .common
                        .cooldowns
                        .add("minecraft:ender_pearl".into(), 5);
                }

                game.tick_guests(lp);
                assert_eq!(
                    std::mem::take(&mut *heard.lock().unwrap()),
                    [
                        ("pre", 123),
                        ("post", 123),
                        ("pre", 124),
                        ("post", 124),
                        ("pre", 126),
                        ("post", 126)
                    ],
                    "the spectator at the edge (125) hears neither hook"
                );
                assert_eq!(luck_left(game), [99, 99, 100, 99], "its effects wait too");
                // Player.tick's ItemCooldowns.tick is the body's as well.
                assert_eq!(pearl_left(game), [4, 4, 5, 4]);

                // Once the chunk it touches loads, its body ticks again.
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((1, 0), Arc::new(Chunk::empty(1, 0)));
                game.tick_guests(lp);
                assert_eq!(
                    std::mem::take(&mut *heard.lock().unwrap()),
                    [
                        ("pre", 123),
                        ("post", 123),
                        ("pre", 124),
                        ("post", 124),
                        ("pre", 125),
                        ("post", 125),
                        ("pre", 126),
                        ("post", 126)
                    ]
                );
                assert_eq!(luck_left(game), [98, 98, 99, 98]);
                assert_eq!(pearl_left(game), [3, 3, 4, 3]);
            });
        })
    });
}

/// A dead spectator touching an unloaded chunk skips `LivingEntity.baseTick`'s `tickDeath` with
/// the rest of `super.tick()`: its death clock waits and it hears no player tick hook, while a
/// dead spectator in loaded chunks counts on (vanilla's death time runs to 20, then the body goes).
#[test]
#[ignore = "daily"]
fn a_dead_spectator_touching_an_unloaded_chunk_does_not_tick_its_death() {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![mod_api::ModEntry::new(
        "log",
        Box::new(Log(Arc::clone(&heard))),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                open_to_lan(game, lp);
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let mut first = placed(1);
                let mut second = placed(2);
                for (g, x) in [(&mut first, 8.5), (&mut second, 15.5)] {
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
                    game.server
                        .players
                        .get_mut(g.player)
                        .unwrap()
                        .mode_parts()
                        .set_mode(sunrise_core::game_mode::GameMode::Spectator);
                    let mut body = game.server.players.get_mut(g.player).unwrap().body_parts();
                    body.seed([x, 64.0, 8.5]);
                    body.body.set_health(0.0);
                    body.death.dead = true;
                }
                let server = &mut game.server;
                server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .extend([first, second], &mut server.players);
                let death_times = |game: &sunrise_gameplay::game::ServerGame<'_>| -> Vec<u32> {
                    let host = game.server.lan.as_ref().unwrap();
                    host.hub
                        .guests
                        .iter()
                        .map(|g| {
                            game.server
                                .players
                                .get(g.player)
                                .unwrap()
                                .body_view()
                                .death
                                .death_time
                        })
                        .collect()
                };

                game.tick_guests(lp);
                assert_eq!(
                    death_times(game),
                    [1, 0],
                    "the edge spectator's death waits"
                );
                assert_eq!(
                    std::mem::take(&mut *heard.lock().unwrap()),
                    [("pre", 123), ("post", 123)]
                );

                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((1, 0), Arc::new(Chunk::empty(1, 0)));
                game.tick_guests(lp);
                assert_eq!(death_times(game), [2, 1]);
                assert_eq!(
                    std::mem::take(&mut *heard.lock().unwrap()),
                    [("pre", 123), ("post", 123), ("pre", 124), ("post", 124)]
                );
            });
        })
    });
}

#[test]
#[ignore = "daily"]
fn guest_body_projects_spectator_flags_on_init_and_hub_mode_change() {
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                open_to_lan(game, lp);
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let spectator = placed(1);
                let switcher = placed(2);
                for guest in [spectator, switcher] {
                    crate::cut_layout::game::server_side::native_entity_refs::tests::push_guest(
                        game, guest,
                    );
                }
                set_mode(game, 1, sunrise_core::game_mode::GameMode::Spectator);
                for conn in [1, 2] {
                    seed_at(game, conn, 8.5);
                    let host = game.server.lan.as_ref().unwrap();
                    let record = game.server.players.by_conn(host, conn).unwrap();
                    assert!(record.body_view().body.motion().is_none());
                }

                // Initialized from a spectator join without priming motion flags by hand.
                game.as_player(lp, 1, |_g, lp| {
                    let p = lp.common.pl.player.as_ref().unwrap();
                    assert!(p.spectator && p.local_spectator);
                });
                let host = game.server.lan.as_ref().unwrap();
                let record = game.server.players.by_conn(host, 1).unwrap();
                let m1 = record.body_view().body.motion().unwrap();
                assert!(m1.spectator && m1.local_spectator);

                // Switcher initializes as survival, then hub switches it to spectator and back.
                game.as_player(lp, 2, |_g, lp| {
                    let p = lp.common.pl.player.as_ref().unwrap();
                    assert!(!p.spectator && !p.local_spectator);
                });
                let world = &lp.common.lv.world;
                let collision = game.collision;
                game.server.lan.as_mut().unwrap().hub.set_game_mode(
                    2,
                    SPECTATOR,
                    world,
                    Some(collision),
                    &mut game.server.players,
                );
                game.as_player(lp, 2, |_g, lp| {
                    let p = lp.common.pl.player.as_ref().unwrap();
                    assert!(p.spectator && p.local_spectator);
                });
                let world = &lp.common.lv.world;
                let collision = game.collision;
                game.server.lan.as_mut().unwrap().hub.set_game_mode(
                    2,
                    0,
                    world,
                    Some(collision),
                    &mut game.server.players,
                );
                game.as_player(lp, 2, |_g, lp| {
                    let p = lp.common.pl.player.as_ref().unwrap();
                    assert!(!p.spectator && !p.local_spectator);
                });
            });
        });
    });
}
