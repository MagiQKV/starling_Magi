#![cfg(test)]

#[cfg(test)]
mod tests {
    use super::super::native_guest_turn_tests::{place_host, with_guests};
    #[cfg(feature = "client")]
    use mod_api::EntityReadError;
    use mod_api::{ChunkRef, LevelReadError, LevelRef, PlayerRef, WorldEpoch};
    use sunrise_gameplay::game::server_side::native_level_players::ControlFlow;
    use sunrise_gameplay_common::game::Dim;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    #[cfg(feature = "client")]
    use sunrise_gameplay_common::game::native_server::NativeServerGameExt1;

    /// Open the Nether and go back, so it is a parked level of the server.
    fn park_the_nether(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ) {
        game.set_root_dim(lp, Dim::Nether).unwrap();
        game.set_root_dim(lp, Dim::Overworld).unwrap();
    }

    fn uuids<E>(
        enumerate: impl FnOnce(
            &mut dyn FnMut(PlayerRef) -> ControlFlow<()>,
        ) -> Result<ControlFlow<()>, E>,
    ) -> Result<Vec<u128>, E> {
        let mut uuids = Vec::new();
        assert_eq!(
            enumerate(&mut |player| {
                uuids.push(player.uuid());
                ControlFlow::Continue(())
            })?,
            ControlFlow::Continue(())
        );
        Ok(uuids)
    }

    fn collect_online_players(
        game: &sunrise_gameplay::game::ServerGame<'_>,
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        level: LevelRef,
    ) -> Vec<(u128, u32)> {
        let mut players = Vec::new();
        assert_eq!(
            level.visit_online_players(
                &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp },
                &mut |player| {
                    players.push((
                        player.uuid(),
                        game.player_body(lp, player).unwrap().id().get(),
                    ));
                    ControlFlow::Continue(())
                }
            ),
            Ok(ControlFlow::Continue(()))
        );
        players
    }

    /// The host and two guests, each named once with their own entity, in and
    /// out of guest turns; a guest in another level is that level's.
    #[test]
    #[ignore = "daily"]
    fn level_players_name_host_and_guests_once_during_turns() {
        with_guests(|game| {
            game.with_turn(|game, lp| {
                park_the_nether(game, lp);
                let _serving =
                    sunrise_gameplay::game::server_side::integrated::tests::install_serving(
                        game, false,
                    );
                place_host(game, lp);
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                assert_eq!(
                    collect_online_players(game, lp, level),
                    [(99, 99), (12, 12), (13, 13)]
                );
                let mut first = Vec::new();
                assert_eq!(
                    level.visit_online_players(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        &mut |player| {
                            first.push(player.uuid());
                            ControlFlow::Break(())
                        }
                    ),
                    Ok(ControlFlow::Break(()))
                );
                assert_eq!(first, [99]);

                game.as_player(lp, 12, |game, lp| {
                    assert_eq!(
                        collect_online_players(game, lp, level),
                        [(12, 12), (13, 13)]
                    );
                    game.as_player(lp, 13, |game, lp| {
                        assert_eq!(
                            collect_online_players(game, lp, level),
                            [(13, 13)],
                            "the outer guest is displaced and cannot resolve"
                        );
                    })
                    .unwrap();
                })
                .unwrap();

                let nether = game.level(lp, "minecraft:the_nether").unwrap();
                let mut unexpected_visits = 0;
                let mut count = |_| {
                    unexpected_visits += 1;
                    ControlFlow::Continue(())
                };
                assert_eq!(
                    nether.visit_online_players(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        &mut count
                    ),
                    Ok(ControlFlow::Continue(()))
                );
                let host = game.server.lan.as_mut().unwrap();
                let moved = host.hub.guests.connection_index(13).unwrap();
                host.hub.guests.update(moved, |guest| {
                    guest.dimension = "minecraft:the_nether".to_owned();
                });
                assert_eq!(
                    collect_online_players(game, lp, level),
                    [(99, 99), (12, 12)]
                );
                assert_eq!(collect_online_players(game, lp, nether), [(13, 13)]);

                let stale =
                    LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
                assert_eq!(
                    stale.visit_online_players(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        &mut count
                    ),
                    Err(LevelReadError::Stale)
                );
                assert_eq!(unexpected_visits, 0);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn level_players_leave_out_fake_players() {
        with_guests(|game| {
            game.with_turn(|game, lp| {
                let _serving =
                    sunrise_gameplay::game::server_side::integrated::tests::install_serving(
                        game, false,
                    );
                place_host(game, lp);
                game.server.next_entity = 100;
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let fake = game.fake_player(lp, level, 1234, "machine").unwrap();
                assert_eq!(
                    collect_online_players(game, lp, level),
                    [(99, 99), (12, 12), (13, 13)]
                );
                let conn = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guests
                    .iter()
                    .find(|g| g.uuid == fake.uuid())
                    .unwrap()
                    .conn;
                game.as_player(lp, conn, |game, lp| {
                    assert_eq!(
                        collect_online_players(game, lp, level),
                        [(12, 12), (13, 13)]
                    );
                })
                .unwrap();
            });
        });
    }

    /// The players whose tracker holds the entity, in server order: a guest far away, the entity's
    /// own player and a fake player are left out, and a stale handle names nothing.
    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn entity_trackers_are_the_guests_that_hold_the_entity() {
        with_guests(|game| {
            game.with_turn(|game, lp| {
                use sunrise_client_gameplay::game::client_side::integrated_client::Integrated;
                use sunrise_gameplay::game::server_side::integrated::Serving;

                let serving = Serving::fixture(0);
                let mut window = Integrated::stopped_for_test();
                window.flags = serving.flags.clone();
                // The tracking pass reads the owner's Entity Distance from the server handle.
                window.set_distances(
                    game.server.settings.render_distance,
                    game.server.settings.simulation_distance,
                    game.server.settings.entity_distance,
                );
                game.server.serving = Some(serving);
                place_host(game, lp);
                game.server.next_entity = 100;
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let fake = game.fake_player(lp, level, 1234, "machine").unwrap();
                for cz in -1..=1 {
                    for cx in -1..=1 {
                        let mut chunk = sunrise_level::chunk::Chunk::empty(cx, cz);
                        chunk.lit = true;
                        lp.common
                            .lv
                            .world
                            .chunks
                            .insert((cx, cz), std::sync::Arc::new(chunk));
                    }
                }
                let hub = &mut game.server.lan.as_mut().unwrap().hub;
                hub.ticks = 10;
                hub.guests.update_all(|g| {
                    g.max_unacknowledged = 64;
                    // These fixtures start in play with the origin chunk already sent.
                    g.sent_chunks.insert((0, 0));
                });
                let id = game
                    .spawn_mob(
                        lp,
                        "minecraft:pig",
                        [2.5, 64.0, 2.5],
                        true,
                        sunrise_gameplay_common::game::creatures::SpawnSite::Finalizing(
                            sunrise_sim::mobs::spawn_rules::Reason::Command,
                        ),
                    )
                    .unwrap();
                let pig = game.entity(lp, id).unwrap();
                let own = game
                    .player_body(lp, game.player(lp, 12).unwrap())
                    .unwrap()
                    .entity();
                for _ in 0..10 {
                    game.tick_lan(lp, false);
                }
                assert_eq!(
                    uuids(|visit| pig.visit_trackers(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Ok(vec![12, 13])
                );
                let mut first = Vec::new();
                assert_eq!(
                    pig.visit_trackers(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        &mut |player| {
                            first.push(player.uuid());
                            ControlFlow::Break(())
                        }
                    ),
                    Ok(ControlFlow::Break(()))
                );
                assert_eq!(first, [12]);
                assert_eq!(
                    uuids(|visit| own.visit_trackers(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Ok(vec![13]),
                    "not its own player"
                );
                assert!(
                    !uuids(|visit| pig.visit_trackers(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    ))
                    .unwrap()
                    .contains(&fake.uuid())
                );

                let host = game.server.lan.as_mut().unwrap();
                let far = host.hub.guests.connection_index(13).unwrap();
                let far_key = host.hub.guests[far].player;
                game.server
                    .players
                    .get_mut(far_key)
                    .unwrap()
                    .body_parts()
                    .body
                    .set_position([900.0, 64.0, 0.0]);
                for _ in 0..10 {
                    game.tick_lan(lp, false);
                }
                assert_eq!(
                    uuids(|visit| pig.visit_trackers(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Ok(vec![12])
                );
                let host = game.server.lan.as_mut().unwrap();
                let last = host.hub.guests.connection_index(12).unwrap();
                let last_key = host.hub.guests[last].player;
                game.server
                    .players
                    .get_mut(last_key)
                    .unwrap()
                    .body_parts()
                    .body
                    .set_position([900.0, 64.0, 0.0]);
                for _ in 0..10 {
                    game.tick_lan(lp, false);
                }
                assert_eq!(
                    pig.visit_trackers(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        &mut |_| panic!("no tracker should be visited")
                    ),
                    Ok(ControlFlow::Continue(()))
                );

                let stale = mod_api::EntityRef::new(
                    WorldEpoch::new(pig.epoch().get() + 1),
                    pig.id(),
                    mod_api::Incarnation::ENTITY,
                );
                assert_eq!(
                    stale.visit_trackers(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        &mut |_| panic!("stale tracker visit")
                    ),
                    Err(EntityReadError::Stale)
                );

                // A live guest in a parked level is not in the level in place: no trackers.
                let host = game.server.lan.as_mut().unwrap();
                let moved = host.hub.guests.connection_index(13).unwrap();
                host.hub.guests.update(moved, |g| {
                    g.dimension = "minecraft:the_nether".to_owned();
                });
                let parked = game
                    .player_body(lp, game.player(lp, 13).unwrap())
                    .unwrap()
                    .entity();
                assert_eq!(
                    parked.visit_trackers(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        &mut |_| panic!("parked tracker visit")
                    ),
                    Err(EntityReadError::Unavailable)
                );
            });
        });
    }

    /// A guest watches a chunk once it is sent inside its view, and stops when
    /// it moves away or the chunk falls past its view distance.
    #[test]
    #[ignore = "daily"]
    fn chunk_watchers_follow_sent_chunks_inside_the_view() {
        with_guests(|game| {
            game.with_turn(|game, lp| {
                park_the_nether(game, lp);
                let _serving =
                    sunrise_gameplay::game::server_side::integrated::tests::install_serving(
                        game, false,
                    );
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let chunk = ChunkRef::new(level, [0, 0]);
                assert_eq!(
                    uuids(|visit| chunk.visit_watchers(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Ok(vec![]),
                    "nothing sent yet"
                );
                let host = game.server.lan.as_mut().unwrap();
                for conn in [12, 13] {
                    let i = host.hub.guests.connection_index(conn).unwrap();
                    host.hub.guests.update(i, |g| {
                        g.center = Some((0, 0));
                        g.sent_chunks.insert((0, 0));
                    });
                }
                assert_eq!(
                    uuids(|visit| chunk.visit_watchers(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Ok(vec![12, 13])
                );
                let mut first = Vec::new();
                assert_eq!(
                    chunk.visit_watchers(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        &mut |player| {
                            first.push(player.uuid());
                            ControlFlow::Break(())
                        }
                    ),
                    Ok(ControlFlow::Break(()))
                );
                assert_eq!(first, [12]);
                game.as_player(lp, 12, |game, lp| {
                    assert_eq!(
                        uuids(|visit| chunk.visit_watchers(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            visit
                        )),
                        Ok(vec![12, 13]),
                        "the acting guest is named once, by its own UUID"
                    );
                })
                .unwrap();

                // View distance 8 (the guests' client setting): ChunkTrackingView.contains
                // keeps a chunk while max(|dx| - 2, 0)^2 + max(|dz| - 2, 0)^2 < 8^2.
                let host = game.server.lan.as_mut().unwrap();
                let far = host.hub.guests.connection_index(13).unwrap();
                assert_eq!(host.hub.guests[far].view_distance, 8);
                host.hub.guests.update(far, |g| g.center = Some((9, 0)));
                assert_eq!(
                    uuids(|visit| chunk.visit_watchers(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Ok(vec![12, 13]),
                    "7 past the buffer"
                );
                let host = game.server.lan.as_mut().unwrap();
                host.hub.guests.update(far, |g| g.center = Some((10, 0)));
                assert_eq!(
                    uuids(|visit| chunk.visit_watchers(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Ok(vec![12]),
                    "8 past the buffer"
                );

                let host = game.server.lan.as_mut().unwrap();
                let near = host.hub.guests.connection_index(12).unwrap();
                host.hub.guests.update(near, |g| {
                    g.dimension = "minecraft:the_nether".to_owned();
                });
                assert_eq!(
                    uuids(|visit| chunk.visit_watchers(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Ok(vec![]),
                    "another level's chunk"
                );
                let nether = game.level(lp, "minecraft:the_nether").unwrap();
                assert_eq!(
                    uuids(|visit| ChunkRef::new(nether, [0, 0]).visit_watchers(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Ok(vec![12])
                );

                let stale = ChunkRef::new(
                    LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension()),
                    [0, 0],
                );
                assert_eq!(
                    stale.visit_watchers(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        &mut |_| panic!("stale watcher visit")
                    ),
                    Err(LevelReadError::Stale)
                );
                assert_eq!(
                    uuids(
                        |visit| ChunkRef::new(level, [i32::MIN, i32::MAX]).visit_watchers(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            visit
                        )
                    ),
                    Ok(vec![])
                );
            });
        });
    }
}
