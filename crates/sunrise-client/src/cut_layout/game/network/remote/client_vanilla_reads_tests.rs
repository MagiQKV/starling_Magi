// Client reads of vanilla state for mods (#4677), on a window joined to a server through
// memory and fed the server's packets as it would receive them.
use crate::game::server_side::native_entity_refs::tests::with_client_game;
use mod_api::ClientHost;
use sunrise_protocol::{
    connection::{ConnReader, ConnWriter},
    packets::play::{self, Clientbound as C},
};

/// The window's own player.
pub(in crate::game) const PLAYER: u32 = 7;

pub(in crate::game) fn spawn() -> play::SpawnInfo {
    play::SpawnInfo {
        dimension_type: 0,
        dimension: "minecraft:overworld".into(),
        seed: 0,
        game_type: 0,
        previous_game_type: None,
        debug: false,
        flat: true,
        last_death: None,
        portal_cooldown: 0,
        sea_level: 63,
    }
}

#[allow(unused_imports)]
pub(in crate::game) use crate::game::client_side::remote_client::tests::client_vanilla_reads_tests::stand;

/// Joins as entity [`PLAYER`] in the overworld.
pub(in crate::game) fn join(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
) -> (ConnReader, ConnWriter) {
    join_world(game, lp, false)
}

/// Joins as [`join`] does, in a hardcore world or not.
pub(in crate::game) fn join_world(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    hardcore: bool,
) -> (ConnReader, ConnWriter) {
    let connection = super::connect_menu_test(game, lp);
    game.handle_packet(
        lp,
        C::Login(play::Login {
            player_id: PLAYER as i32,
            hardcore,
            levels: vec!["minecraft:overworld".into()],
            max_players: 20,
            chunk_radius: 2,
            simulation_distance: 2,
            reduced_debug_info: false,
            show_death_screen: true,
            limited_crafting: false,
            spawn: spawn(),
            online_mode: false,
            enforces_secure_chat: false,
        }),
    )
    .unwrap();
    stand(game, lp, 1);
    connection
}

/// The server adds entity `id` of `kind` beside the player.
pub(in crate::game) fn add(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    id: u32,
    kind: &str,
) {
    let kind = game
        .client
        .remote
        .as_ref()
        .unwrap()
        .builtin
        .get("minecraft:entity_type")
        .unwrap()
        .id(kind)
        .unwrap();
    game.handle_packet(
        lp,
        C::AddEntity(play::AddEntity {
            id: id as i32,
            uuid: 0x4677_0000 + u128::from(id),
            kind,
            position: [2.5, 64.0, 2.5],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        }),
    )
    .unwrap();
}

fn replica_key(
    game: &sunrise_client_gameplay::game::ClientGame<'_>,
    id: u32,
) -> Option<sunrise_sim::store::key::EntityKey> {
    game.client.replicas.key_by_wire_i32(id as i32)
}

/// Applies `f` to replica `key`'s synced slots and writes them back as a server sync lands.
fn write_replica_synced(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &sunrise_client_gameplay::game::ClientTurn,
    key: sunrise_sim::store::key::EntityKey,
    f: impl FnOnce(&mut sunrise_sim::mobs::MobSyncedWork),
) {
    let store = &game.client.replica_store;
    let mut work = sunrise_sim::mobs::MobSyncedWork::lend(
        store.base(key).unwrap(),
        store.cold(key).unwrap(),
        store.body(key).unwrap(),
    )
    .unwrap();
    f(&mut work);
    let base = *game.client.replica_store.base(key).unwrap();
    let mut edit = game.client.replica_store.edit();
    let mut synced = edit
        .synced(sunrise_sim::store::occupant::ClientOccupant(key))
        .unwrap();
    work.write_back(
        lp.common.lv.bodies.mobs.get(key).unwrap(),
        &base,
        &mut synced,
    );
}

/// `EntityRef::tick_count` of entity `id`, read through a client host.
pub(in crate::game) fn tick_count(
    game: &sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &sunrise_client_gameplay::game::ClientTurn,
    id: u32,
) -> Option<i32> {
    game.entity(lp, id)?
        .tick_count(
            &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp }
                as &dyn ClientHost,
        )
}

/// `Entity.tickCount` on a client is its copy's own counter: `ClientLevel.tickNonPassenger`'s
/// `commonTick` counts each client tick from the entity's arrival, and the new `LocalPlayer`
/// that `handleRespawn` makes starts again at 0.
#[test]
#[ignore = "daily"]
fn a_client_counts_its_copies_ticks_and_a_respawned_player_starts_at_zero() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::remote::tests::client_vanilla_reads_tests::a_client_counts_its_copies_ticks_and_a_respawned_player_starts_at_zero",
        || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let _connection = join(game, lp);
                    // Every kind counts, not only those the server read covers.
                    let kinds = [
                        (20, "minecraft:pig"),
                        (21, "minecraft:minecart"),
                        (22, "minecraft:oak_boat"),
                        (23, "minecraft:arrow"),
                        (24, "minecraft:armor_stand"),
                        (25, "minecraft:item_display"),
                    ];
                    for (id, kind) in kinds {
                        add(game, lp, id, kind);
                    }
                    let counts =
                        |game: &sunrise_client_gameplay::game::ClientGame<'_>,
                         lp: &sunrise_client_gameplay::game::ClientTurn| {
                            [PLAYER, 20, 21, 22, 23, 24, 25].map(|id| tick_count(game, lp, id))
                        };
                    assert_eq!(counts(game, lp), [Some(0); 7]);
                    for _ in 0..3 {
                        game.tick_remote(lp).unwrap();
                    }
                    assert_eq!(counts(game, lp), [Some(3); 7]);

                    game.handle_packet(
                        lp,
                        C::Respawn(play::Respawn {
                            spawn: spawn(),
                            keep: 0,
                        }),
                    )
                    .unwrap();
                    stand(game, lp, 2);
                    let mut expected = [Some(3); 7];
                    expected[0] = Some(0);
                    assert_eq!(counts(game, lp), expected);
                    game.tick_remote(lp).unwrap();
                    let mut expected = [Some(4); 7];
                    expected[0] = Some(1);
                    assert_eq!(counts(game, lp), expected);
                });
            });
        },
    );
}

/// The count follows the client's entity pass, not the player's motion: an admitted local player
/// is told and counts before `LocalPlayer.tick`'s loaded-only update and while it sleeps, a frozen
/// level still ticks the player and the cart carrying it (`TickRateManager.isEntityFrozen`). A
/// root counts at its own visit, after its `EntityTickEvent.Pre`; a passenger counts before its
/// Pre (`tickPassenger`); `PlayerTickEvent.Pre`, inside the player's tick, already sees the
/// player's new count.
#[test]
#[ignore = "daily"]
fn the_client_count_follows_the_entity_tick_not_the_motion() {
    use mod_api::{EntityTickPreEvent, HostSide, PlayerTickPreEvent};
    use std::sync::{Arc, Mutex};
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::remote::tests::client_vanilla_reads_tests::the_client_count_follows_the_entity_tick_not_the_motion",
        || {
            /// The counts each callback read, by entity id.
            struct Seen(Arc<Mutex<Vec<(u32, Option<i32>)>>>);
            #[mod_api::__subscriptions]
            impl mod_api::Hooks for Seen {
                fn entity_tick_pre(
                    &self,
                    host: HostSide<'_>,
                    event: &mut EntityTickPreEvent<'_>,
                ) -> mod_api::Flow {
                    let HostSide::Client(host) = host else {
                        return mod_api::Flow::Continue;
                    };
                    let id = event.entity;
                    let count = host.entity(id).and_then(|e| e.tick_count(host));
                    self.0.lock().unwrap().push((id, count));
                    mod_api::Flow::Continue
                }
                fn player_tick_pre(&self, host: HostSide<'_>, event: &mut PlayerTickPreEvent) {
                    let HostSide::Client(host) = host else {
                        return;
                    };
                    let Some(body) = event.player.body(host) else {
                        return;
                    };
                    let count = body.entity().tick_count(host);
                    self.0
                        .lock()
                        .unwrap()
                        .push((body.entity().id().get(), count));
                }
            }
            let seen = Arc::new(Mutex::new(Vec::new()));
            let mods = vec![mod_api::ModEntry::new("seen", Box::new(Seen(seen.clone())))].into();
            mod_platform::testing::with_mods(mods, || {
                with_client_game(|game| {
                    game.with_here(|game, lp| {
                        let _connection = join(game, lp);
                        add(game, lp, 20, "minecraft:pig");
                        add(game, lp, 21, "minecraft:minecart");
                        let counts = |game: &sunrise_client_gameplay::game::ClientGame<'_>, lp: &sunrise_client_gameplay::game::ClientTurn| {
                            [PLAYER, 20, 21].map(|id| tick_count(game, lp, id))
                        };
                        // Before the client has loaded: the player counts, its tick does not run.
                        game.client.remote.as_mut().unwrap().loaded_sent = false;
                        game.tick_remote(lp).unwrap();
                        assert_eq!(counts(game, lp), [Some(1); 3]);
                        game.client.remote.as_mut().unwrap().loaded_sent = true;
                        // Asleep.
                        lp.common.pl.sleeping = Some([0, 64, 0]);
                        game.tick_remote(lp).unwrap();
                        assert_eq!(counts(game, lp), [Some(2); 3]);
                        lp.common.pl.sleeping = None;
                        // A frozen level: the player and the cart it rides, not the pig.
                        game.handle_packet(
                            lp,
                            C::TickingState(play::TickingState {
                                rate: 20.0,
                                frozen: true,
                            }),
                        )
                        .unwrap();
                        game.handle_packet(
                            lp,
                            C::SetPassengers(play::SetPassengers {
                                vehicle: 21,
                                passengers: vec![PLAYER as i32],
                            }),
                        )
                        .unwrap();
                        game.tick_remote(lp).unwrap();
                        assert_eq!(counts(game, lp), [Some(3), Some(2), Some(3)]);

                        let seen = seen.lock().unwrap();
                        // The pig's Pre read 0 then 1 (before its visit counts it). The player's
                        // Pre read 0 before loading, 1 asleep, then 3 as the cart's passenger,
                        // counted first; its PlayerTickEvent.Pre (once loaded) read 2 and 3.
                        let of = |id: u32| {
                            seen.iter()
                                .filter(|(seen, _)| *seen == id)
                                .map(|(_, count)| *count)
                                .collect::<Vec<_>>()
                        };
                        assert_eq!(of(20), [Some(0), Some(1)]);
                        assert_eq!(of(PLAYER), [Some(0), Some(1), Some(2), Some(3), Some(3)]);
                    });
                });
            });
        },
    );
}

/// A root counts at its own visit, after its `EntityTickEvent.Pre` let it through
/// (`tickNonPassenger`), so a canceled root does not count; a passenger counts before its own
/// tick whatever its Pre answers (`tickPassenger`).
#[test]
#[ignore = "daily"]
fn a_canceled_root_does_not_count_and_a_passenger_does() {
    use mod_api::{EntityTickPreEvent, HostSide};
    use std::sync::{Arc, Mutex};
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::remote::tests::client_vanilla_reads_tests::a_canceled_root_does_not_count_and_a_passenger_does",
        || {
            /// Cancels pigs 20 (a root) and 22 (a passenger), and records what each Pre read.
            struct Cancel(Arc<Mutex<Vec<(u32, Option<i32>)>>>);
            #[mod_api::__subscriptions]
            impl mod_api::Hooks for Cancel {
                fn entity_tick_pre(
                    &self,
                    host: HostSide<'_>,
                    event: &mut EntityTickPreEvent<'_>,
                ) -> mod_api::Flow {
                    let HostSide::Client(host) = host else {
                        return mod_api::Flow::Continue;
                    };
                    let id = event.entity;
                    let count = host.entity(id).and_then(|e| e.tick_count(host));
                    self.0.lock().unwrap().push((id, count));
                    if id == 20 || id == 22 {
                        mod_api::Flow::Cancel
                    } else {
                        mod_api::Flow::Continue
                    }
                }
            }
            let seen = Arc::new(Mutex::new(Vec::new()));
            let mods = vec![mod_api::ModEntry::new(
                "cancel",
                Box::new(Cancel(seen.clone())),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                with_client_game(|game| {
                    game.with_here(|game, lp| {
                        let _connection = join(game, lp);
                        for id in [20, 21, 22, 23] {
                            add(game, lp, id, "minecraft:pig");
                        }
                        game.handle_packet(
                            lp,
                            C::SetPassengers(play::SetPassengers {
                                vehicle: 23,
                                passengers: vec![22],
                            }),
                        )
                        .unwrap();
                        for _ in 0..2 {
                            game.tick_remote(lp).unwrap();
                        }
                        let counts = [20, 21, 22, 23].map(|id| tick_count(game, lp, id));
                        assert_eq!(counts, [Some(0), Some(2), Some(2), Some(2)]);
                        let seen = seen.lock().unwrap();
                        let of = |id: u32| {
                            seen.iter()
                                .filter(|(seen, _)| *seen == id)
                                .map(|(_, count)| *count)
                                .collect::<Vec<_>>()
                        };
                        // A root's Pre reads the count its last tick left; a passenger's, told inside
                        // its ride visit (`Entity.rideTick`), the count that visit just added.
                        assert_eq!(of(20), [Some(0), Some(0)]);
                        assert_eq!(of(21), [Some(0), Some(1)]);
                        assert_eq!(of(22), [Some(1), Some(2)]);
                        assert_eq!(of(23), [Some(0), Some(1)]);
                    });
                });
            });
        },
    );
}

/// Each entity counts at its own visit, so a callback reading another entity sees the count its
/// visits so far left: told alone, a vehicle's Pre and Post read its passenger's old count (the
/// passenger's ride visit comes after them, and counts it even when its own Pre is canceled),
/// and the first root's callbacks read a later root's old count.
#[test]
#[ignore = "daily"]
fn callbacks_read_other_entities_counts_as_their_visits_left_them() {
    use mod_api::{EntityTickPostEvent, EntityTickPreEvent, HostSide};
    use std::sync::{Arc, Mutex};
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::remote::tests::client_vanilla_reads_tests::callbacks_read_other_entities_counts_as_their_visits_left_them",
        || {
            type Seen = Vec<(&'static str, u32, [Option<i32>; 3])>;
            /// Pigs are told alone; each callback reads pigs 20, 21 and 22, and 21's Pre is
            /// canceled.
            struct Read(Arc<Mutex<Seen>>);
            impl Read {
                fn read(&self, host: HostSide<'_>, moment: &'static str, entities: &[u32]) {
                    let HostSide::Client(host) = host else {
                        return;
                    };
                    let counts =
                        [20, 21, 22].map(|id| host.entity(id).and_then(|e| e.tick_count(host)));
                    // The pigs' own turns only: the local player's is another test's.
                    for &id in entities.iter().filter(|id| (20..=22).contains(*id)) {
                        self.0.lock().unwrap().push((moment, id, counts));
                    }
                }
            }
            #[mod_api::__subscriptions]
            impl mod_api::Hooks for Read {
                fn entity_tick_pre(
                    &self,
                    host: HostSide<'_>,
                    event: &mut EntityTickPreEvent<'_>,
                ) -> mod_api::Flow {
                    self.read(host, "pre", std::slice::from_ref(&event.entity));
                    if event.entity == 21 {
                        mod_api::Flow::Cancel
                    } else {
                        mod_api::Flow::Continue
                    }
                }
                fn entity_tick_post(
                    &self,
                    host: HostSide<'_>,
                    event: &mut EntityTickPostEvent<'_>,
                ) {
                    self.read(host, "post", std::slice::from_ref(&event.entity));
                }
            }
            let seen = Arc::new(Mutex::new(Vec::new()));
            let mods = vec![mod_api::ModEntry::new("read", Box::new(Read(seen.clone())))].into();
            mod_platform::testing::with_mods(mods, || {
                with_client_game(|game| {
                    game.with_here(|game, lp| {
                        let _connection = join(game, lp);
                        // Pig 20 carries pig 21; pig 22 is a later root.
                        for id in [20, 21, 22] {
                            add(game, lp, id, "minecraft:pig");
                        }
                        game.handle_packet(
                            lp,
                            C::SetPassengers(play::SetPassengers {
                                vehicle: 20,
                                passengers: vec![21],
                            }),
                        )
                        .unwrap();
                        game.tick_remote(lp).unwrap();
                        let counts = [20, 21, 22].map(|id| tick_count(game, lp, id));
                        assert_eq!(counts, [Some(1), Some(1), Some(1)]);
                        assert_eq!(
                            *seen.lock().unwrap(),
                            [
                                ("pre", 20, [Some(0), Some(0), Some(0)]),
                                ("post", 20, [Some(1), Some(0), Some(0)]),
                                ("pre", 21, [Some(1), Some(1), Some(0)]),
                                ("pre", 22, [Some(1), Some(1), Some(0)]),
                                ("post", 22, [Some(1), Some(1), Some(1)]),
                            ]
                        );
                    });
                });
            });
        },
    );
}

/// The two facts `Hud.nextContextualInfoState` reads, as a client mod reads them:
/// `LocalPlayer.jumpableVehicle` (a saddled mount that jumps, not a pig) and
/// `ClientWaypointManager.hasWaypoints` (any waypoint the server tracks for this client).
#[test]
#[ignore = "daily"]
fn the_contextual_bar_facts_read_the_jumpable_mount_and_the_tracked_waypoints() {
    use sunrise_client::locator_bar::ContextualBar;
    use sunrise_protocol::packets::play::{TrackedWaypoint, WaypointId, WaypointTarget};
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::remote::tests::client_vanilla_reads_tests::the_contextual_bar_facts_read_the_jumpable_mount_and_the_tracked_waypoints",
        || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let _connection = join(game, lp);
                    let facts =
                        |game: &sunrise_client_gameplay::game::ClientGame<'_>,
                         lp: &sunrise_client_gameplay::game::ClientTurn| {
                            let host: &dyn ClientHost =
                                &sunrise_client_gameplay::game::client_side::ClientAtRef {
                                    g: game,
                                    lp,
                                };
                            (host.jumpable_vehicle(), host.has_waypoints())
                        };
                    assert_eq!(facts(game, lp), (None, false));
                    let ride = |game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
                                lp: &mut sunrise_client_gameplay::game::ClientTurn,
                                vehicle: u32,
                                passengers: Vec<i32>| {
                        game.handle_packet(
                            lp,
                            C::SetPassengers(play::SetPassengers {
                                vehicle: vehicle as i32,
                                passengers,
                            }),
                        )
                        .unwrap();
                    };
                    for (id, kind) in [
                        (30, "minecraft:horse"),
                        (31, "minecraft:pig"),
                        (32, "minecraft:camel"),
                    ] {
                        add(game, lp, id, kind);
                        let key = replica_key(game, id).unwrap();
                        lp.common
                            .lv
                            .bodies
                            .mobs
                            .get_mut(key)
                            .unwrap()
                            .extra
                            .set_saddled(true);
                    }
                    ride(game, lp, 30, vec![PLAYER as i32]);
                    let horse = game.entity(lp, 30);
                    assert!(horse.is_some());
                    assert_eq!(facts(game, lp), (horse, false));
                    assert_eq!(game.contextual_bar(lp), ContextualBar::JumpableVehicle);
                    // In the second seat the player does not control the horse
                    // (`getControlledVehicle`), so it has no jumpable vehicle and no jump bar.
                    add(game, lp, 33, "minecraft:zombie");
                    ride(game, lp, 30, vec![33, PLAYER as i32]);
                    assert_eq!(facts(game, lp), (None, false));
                    assert_ne!(game.contextual_bar(lp), ContextualBar::JumpableVehicle);
                    // A saddle only steers a pig.
                    ride(game, lp, 30, Vec::new());
                    ride(game, lp, 31, vec![PLAYER as i32]);
                    assert_eq!(facts(game, lp), (None, false));
                    // A camel jumps (dashes) unless it sits (`Camel.canJump`, `refuseToMove`).
                    ride(game, lp, 31, Vec::new());
                    ride(game, lp, 32, vec![PLAYER as i32]);
                    let camel = game.entity(lp, 32);
                    assert!(camel.is_some());
                    assert_eq!(facts(game, lp), (camel, false));
                    let camel_key = replica_key(game, 32).unwrap();
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(camel_key)
                        .unwrap()
                        .extra
                        .camel_sitting = true;
                    assert_eq!(facts(game, lp), (None, false));
                    assert_ne!(game.contextual_bar(lp), ContextualBar::JumpableVehicle);
                    ride(game, lp, 32, Vec::new());

                    let waypoint = |operation| {
                        C::TrackedWaypoint(TrackedWaypoint {
                            operation,
                            id: WaypointId::Uuid(0x4677),
                            style: sunrise_core::identifier::Identifier::parse("minecraft:default")
                                .unwrap(),
                            color: None,
                            target: WaypointTarget::Block([40, 64, 40]),
                        })
                    };
                    game.handle_packet(lp, waypoint(0)).unwrap();
                    assert_eq!(facts(game, lp), (None, true));
                    assert_eq!(game.contextual_bar(lp), ContextualBar::Locator);
                    game.handle_packet(lp, waypoint(1)).unwrap();
                    assert_eq!(facts(game, lp), (None, false));
                });
            });
        },
    );
}

/// `handleRespawn` admits the new `LocalPlayer` at once: its count reads 0 from then, and the
/// client level ticks it, before the server's first teleport gives it a body.
#[test]
#[ignore = "daily"]
fn a_respawned_player_counts_from_its_admission() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::remote::tests::client_vanilla_reads_tests::a_respawned_player_counts_from_its_admission",
        || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let _connection = join(game, lp);
                    game.tick_remote(lp).unwrap();
                    game.tick_remote(lp).unwrap();
                    assert_eq!(tick_count(game, lp, PLAYER), Some(2));
                    game.handle_packet(
                        lp,
                        C::Respawn(play::Respawn {
                            spawn: spawn(),
                            keep: 0,
                        }),
                    )
                    .unwrap();
                    assert!(lp.common.pl.player.is_none());
                    let me = mod_api::EntityRef::new(
                        game.native_lifecycle.epoch().unwrap(),
                        mod_api::EntityId::new(PLAYER).unwrap(),
                        mod_api::Incarnation::ENTITY,
                    );
                    let count =
                        |game: &sunrise_client_gameplay::game::ClientGame<'_>,
                         lp: &sunrise_client_gameplay::game::ClientTurn| {
                            me.tick_count(
                                &sunrise_client_gameplay::game::client_side::ClientAtRef {
                                    g: game,
                                    lp,
                                } as &dyn ClientHost,
                            )
                        };
                    assert_eq!(count(game, lp), Some(0));
                    game.tick_remote(lp).unwrap();
                    assert_eq!(count(game, lp), Some(1));
                    stand(game, lp, 2);
                    assert_eq!(count(game, lp), Some(1));
                    game.tick_remote(lp).unwrap();
                    assert_eq!(count(game, lp), Some(2));
                });
            });
        },
    );
}

/// `LocalPlayer.jumpableVehicle` asks nothing of the mount's health: a saddled horse the player
/// controls stays its jumpable vehicle, and the jump bar's, while it dies.
#[test]
#[ignore = "daily"]
fn a_dying_mount_stays_the_jumpable_vehicle() {
    use sunrise_client::locator_bar::ContextualBar;
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::remote::tests::client_vanilla_reads_tests::a_dying_mount_stays_the_jumpable_vehicle",
        || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let _connection = join(game, lp);
                    add(game, lp, 30, "minecraft:horse");
                    let mount_key = replica_key(game, 30).unwrap();
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(mount_key)
                        .unwrap()
                        .extra
                        .set_saddled(true);
                    game.handle_packet(
                        lp,
                        C::SetPassengers(play::SetPassengers {
                            vehicle: 30,
                            passengers: vec![PLAYER as i32],
                        }),
                    )
                    .unwrap();
                    let horse = game.entity(lp, 30);
                    assert!(horse.is_some());
                    let key = replica_key(game, 30).unwrap();
                    write_replica_synced(game, lp, key, |w| w.set_health(0.0));
                    assert_eq!(
                        (&sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: &*game,
                            lp: &*lp
                        } as &dyn ClientHost)
                            .jumpable_vehicle(),
                        horse
                    );
                    assert_eq!(game.contextual_bar(lp), ContextualBar::JumpableVehicle);
                });
            });
        },
    );
}

/// `LocalPlayer.getJumpRidingScale` (#5637): 0 off a mount, then the charge the held jump key
/// builds on a saddled horse (0.1 a tick), as the jump bar reads it; 0 again after the first
/// player tick off the horse, which resets it as `LocalPlayer.aiStep` does.
#[test]
#[ignore = "daily"]
fn the_jump_riding_scale_follows_the_charge_on_a_jumpable_mount() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::remote::tests::client_vanilla_reads_tests::the_jump_riding_scale_follows_the_charge_on_a_jumpable_mount",
        || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let _connection = join(game, lp);
                    let scale =
                        |game: &sunrise_client_gameplay::game::ClientGame<'_>,
                         lp: &sunrise_client_gameplay::game::ClientTurn| {
                            (&sunrise_client_gameplay::game::client_side::ClientAtRef {
                                g: game,
                                lp,
                            } as &dyn ClientHost)
                                .jump_riding_scale()
                        };
                    assert_eq!(scale(game, lp), 0.0);
                    add(game, lp, 30, "minecraft:horse");
                    let horse = replica_key(game, 30).unwrap();
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(horse)
                        .unwrap()
                        .extra
                        .set_saddled(true);
                    game.handle_packet(
                        lp,
                        C::SetPassengers(play::SetPassengers {
                            vehicle: 30,
                            passengers: vec![PLAYER as i32],
                        }),
                    )
                    .unwrap();
                    let held = sunrise_sim::sprint::Keys {
                        jump: true,
                        ..Default::default()
                    };
                    // The first held tick starts the charge at 0; each later one adds 0.1.
                    let saddled_jumpable = lp.common.lv.bodies.mobs.get(horse).is_some_and(|m| {
                        m.extra.saddled()
                            && sunrise_gameplay_common::game::mounts_common::jumps(m.species())
                    });
                    for expected in [0.0, 0.1, 0.2, 0.3] {
                        sunrise_gameplay_common::game::mounts_common::charge_mount_jump_state(
                            &mut lp.common.pl.mount,
                            saddled_jumpable,
                            held,
                        );
                        assert!(
                            (scale(game, lp) - expected).abs() < 1e-6,
                            "{}",
                            scale(game, lp)
                        );
                    }
                    game.handle_packet(
                        lp,
                        C::SetPassengers(play::SetPassengers {
                            vehicle: 30,
                            passengers: Vec::new(),
                        }),
                    )
                    .unwrap();
                    game.tick_local_player(lp, Vec::new(), 7, None).unwrap();
                    assert_eq!(
                        scale(game, lp),
                        0.0,
                        "the tick off the horse resets the charge"
                    );
                });
            });
        },
    );
}

/// NeoForge's `ICommonPacketListener.hasChannel` (#4677) and `getConnectionType` (#7142, #7172):
/// the send test of `send_payload_to_server` for the current phase, against a server that
/// negotiated a mod's optional channel and against a vanilla server that offered nothing, plus
/// `ConnectionType` surviving reconfiguration and disconnect callbacks until replaced by a new
/// negotiation.
#[test]
#[ignore = "daily"]
fn has_channel_follows_what_the_server_negotiated() {
    use mod_api::{
        ClientPlayerLoggingOutEvent, ConnectionType, Hooks, IPayloadContext, IPayloadHandler,
        ModEntry, PayloadAccepted, PayloadBytes, PayloadHandleError, PayloadId, PayloadSendError,
        Registrar,
    };
    use std::{
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };
    use sunrise_core::nbt::Tag;
    use sunrise_protocol::packets::{Empty, configuration as cfg};
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::remote::tests::client_vanilla_reads_tests::has_channel_follows_what_the_server_negotiated",
        || {
            const CHANNEL: &str = "channels:to_server";
            struct Handler;
            impl IPayloadHandler for Handler {
                fn handle(
                    &self,
                    _: PayloadBytes,
                    _: &mut dyn IPayloadContext,
                ) -> Result<(), PayloadHandleError> {
                    Ok(())
                }
            }
            struct Mod {
                logout_kinds: Arc<Mutex<Vec<Option<ConnectionType>>>>,
            }
            #[mod_api::__subscriptions]
            impl Hooks for Mod {
                fn register(
                    &self,
                    registrar: &mut dyn Registrar,
                    _: &mod_api::RegistrationContext,
                ) {
                    registrar
                        .payload_handlers()
                        .registrar("1")
                        .optional()
                        .play_to_server(PayloadId(CHANNEL.into()), Arc::new(Handler));
                }

                fn client_player_logging_out(
                    &self,
                    host: &mut dyn ClientHost,
                    _: &mut ClientPlayerLoggingOutEvent,
                ) {
                    self.logout_kinds
                        .lock()
                        .unwrap()
                        .push(host.server_connection_type());
                }
            }
            let poll_until =
                |game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
                 lp: &mut sunrise_client_gameplay::game::ClientTurn,
                 predicate: &dyn Fn(&sunrise_client_gameplay::game::ClientGame<'_>) -> bool,
                 what: &str| {
                    let deadline = Instant::now() + Duration::from_secs(5);
                    while !predicate(game) {
                        assert!(Instant::now() < deadline, "timed out waiting for {what}");
                        game.poll_remote_events(lp, false).unwrap();
                        if !predicate(game) {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                    }
                };
            let id = PayloadId(CHANNEL.into());
            let other = PayloadId("channels:undeclared".into());
            let logout_kinds = Arc::new(Mutex::new(Vec::new()));
            let mods = vec![ModEntry::new(
                "channels",
                Box::new(Mod {
                    logout_kinds: Arc::clone(&logout_kinds),
                }),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                // A server that declares the channel too, then reconfigures and disconnects
                // mid-reconfiguration: the peer kind survives both reconfiguration and disconnect.
                with_client_game(|game| {
                    game.with_here(|game, lp| {
                        assert!(
                            !(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                                g: &*game,
                                lp: &*lp
                            } as &dyn ClientHost)
                                .has_channel(&id)
                        );
                        assert_eq!(
                            (&sunrise_client_gameplay::game::client_side::ClientAtRef {
                                g: &*game,
                                lp: &*lp
                            } as &dyn ClientHost)
                                .server_connection_type(),
                            None
                        );
                        let local = sunrise_sim::raw_payloads::Local::capture(
                            sunrise_sim::raw_payloads::Side::Server,
                        )
                        .unwrap();
                        let (mut reader, mut writer) =
                            super::connect_play_test(game, lp, |reader, writer| {
                                super::offer_test_payloads(reader, writer, &local.manifest);
                            });
                        {
                            let host: &mut dyn ClientHost =
                                &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                    g: game,
                                    lp,
                                };
                            assert_eq!(
                                host.server_connection_type(),
                                Some(ConnectionType::Sunrise)
                            );
                            assert!(host.has_channel(&id));
                            assert!(!host.has_channel(&other));
                            assert_eq!(
                                host.send_payload_to_server(&id, PayloadBytes(vec![1])),
                                Ok(PayloadAccepted::Queued)
                            );
                        }
                        logout_kinds.lock().unwrap().clear();
                        writer.send(&C::StartConfiguration(Empty).encode()).unwrap();
                        poll_until(
                            game,
                            lp,
                            &|g| {
                                g.client
                                    .remote
                                    .as_ref()
                                    .is_some_and(|r| r.reconfiguring.is_some())
                            },
                            "reconfiguration start",
                        );
                        loop {
                            let (pkt_id, body) = reader.recv().unwrap();
                            if matches!(
                                play::Serverbound::decode(pkt_id, &body).unwrap(),
                                play::Serverbound::ConfigurationAcknowledged(_)
                            ) {
                                break;
                            }
                        }
                        assert_eq!(
                            (&sunrise_client_gameplay::game::client_side::ClientAtRef {
                                g: &*game,
                                lp: &*lp
                            } as &dyn ClientHost)
                                .server_connection_type(),
                            Some(ConnectionType::Sunrise)
                        );
                        assert!(
                            !(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                                g: &*game,
                                lp: &*lp
                            } as &dyn ClientHost)
                                .has_channel(&id)
                        );
                        writer
                            .send(
                                &cfg::Clientbound::Disconnect(cfg::Disconnect {
                                    reason: Tag::String("reconfig disconnect".into()),
                                })
                                .encode(),
                            )
                            .unwrap();
                        poll_until(
                            game,
                            lp,
                            &|g| g.client.remote.is_none(),
                            "reconfiguration disconnect",
                        );
                        assert_eq!(
                            std::mem::take(&mut *logout_kinds.lock().unwrap()),
                            vec![Some(ConnectionType::Sunrise)],
                            "disconnect callback during reconfiguration must still read Sunrise"
                        );
                    });
                });
                // Reconfiguration replaces the peer kind once a new negotiation completes.
                with_client_game(|game| {
                    game.with_here(|game, lp| {
                        let local = sunrise_sim::raw_payloads::Local::capture(
                            sunrise_sim::raw_payloads::Side::Server,
                        )
                        .unwrap();
                        let (mut reader, mut writer) =
                            super::connect_play_test(game, lp, |reader, writer| {
                                super::offer_test_payloads(reader, writer, &local.manifest);
                            });
                        assert_eq!(
                            (&sunrise_client_gameplay::game::client_side::ClientAtRef {
                                g: &*game,
                                lp: &*lp
                            } as &dyn ClientHost)
                                .server_connection_type(),
                            Some(ConnectionType::Sunrise)
                        );
                        logout_kinds.lock().unwrap().clear();
                        writer.send(&C::StartConfiguration(Empty).encode()).unwrap();
                        poll_until(
                            game,
                            lp,
                            &|g| {
                                g.client
                                    .remote
                                    .as_ref()
                                    .is_some_and(|r| r.reconfiguring.is_some())
                            },
                            "reconfiguration start before replacement",
                        );
                        loop {
                            let (pkt_id, body) = reader.recv().unwrap();
                            if matches!(
                                play::Serverbound::decode(pkt_id, &body).unwrap(),
                                play::Serverbound::ConfigurationAcknowledged(_)
                            ) {
                                break;
                            }
                        }
                        assert_eq!(
                            (&sunrise_client_gameplay::game::client_side::ClientAtRef {
                                g: &*game,
                                lp: &*lp
                            } as &dyn ClientHost)
                                .server_connection_type(),
                            Some(ConnectionType::Sunrise)
                        );
                        // Complete the second configuration without an offer -> Other.
                        writer
                            .send(&cfg::Clientbound::FinishConfiguration(Empty).encode())
                            .unwrap();
                        game.acknowledge_test_configuration(lp);
                        let (pkt_id, body) = reader.recv().unwrap();
                        assert!(matches!(
                            cfg::Serverbound::decode(pkt_id, &body).unwrap(),
                            cfg::Serverbound::FinishConfiguration(_)
                        ));
                        assert_eq!(
                            (&sunrise_client_gameplay::game::client_side::ClientAtRef {
                                g: &*game,
                                lp: &*lp
                            } as &dyn ClientHost)
                                .server_connection_type(),
                            Some(ConnectionType::Other)
                        );
                        assert!(
                            !(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                                g: &*game,
                                lp: &*lp
                            } as &dyn ClientHost)
                                .has_channel(&id)
                        );
                        game.leave_server(lp, None).unwrap();
                        assert_eq!(
                            std::mem::take(&mut *logout_kinds.lock().unwrap()),
                            vec![Some(ConnectionType::Other)],
                            "disconnect callback after replacement negotiation must read Other"
                        );
                    });
                });
                // A vanilla server: no offer, so the optional channel is absent.
                with_client_game(|game| {
                    game.with_here(|game, lp| {
                        let _connection = super::connect_play_test(game, lp, |_, _| {});
                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        assert_eq!(host.server_connection_type(), Some(ConnectionType::Other));
                        assert!(!host.has_channel(&id));
                        assert_eq!(
                            host.send_payload_to_server(&id, PayloadBytes(vec![1])),
                            Err(PayloadSendError::UnsupportedPeer(id.clone()))
                        );
                    });
                });
            });
        },
    );
}

/// `Entity.showVehicleHealth` is `instanceof LivingEntity` with no override: on a client the
/// local player and a tracked horse answer true, a tracked boat and minecart false.
#[test]
#[ignore = "daily"]
fn a_client_reads_whether_a_vehicle_shows_its_health_from_its_type() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::remote::tests::client_vanilla_reads_tests::a_client_reads_whether_a_vehicle_shows_its_health_from_its_type",
        || {
            with_client_game(|game| {
                game.with_here(|game, lp2| {
                    let _connection = join(game, lp2);
                    add(game, lp2, 30, "minecraft:horse");
                    add(game, lp2, 31, "minecraft:oak_boat");
                    add(game, lp2, 32, "minecraft:minecart");
                    let shows = |game: &sunrise_client_gameplay::game::ClientGame<'_>,
                                 lp: &sunrise_client_gameplay::game::ClientTurn,
                                 id: u32| {
                        game.entity(lp, id)?.shows_vehicle_health(
                            &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp }
                                as &dyn ClientHost,
                        )
                    };
                    assert_eq!(shows(game, lp2, PLAYER), Some(true));
                    assert_eq!(shows(game, lp2, 30), Some(true));
                    assert_eq!(shows(game, lp2, 31), Some(false));
                    assert_eq!(shows(game, lp2, 32), Some(false));
                });
            });
        },
    );
}

/// `LevelData.isHardcore` on a client is the login packet's flag (`ClientPacketListener.handleLogin`
/// builds the client level's data from it), read through the level the client is in.
#[test]
#[ignore = "daily"]
fn a_client_reads_hardcore_from_the_login_for_the_level_it_is_in() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::remote::tests::client_vanilla_reads_tests::a_client_reads_hardcore_from_the_login_for_the_level_it_is_in",
        || {
            for hardcore in [false, true] {
                with_client_game(|game| {
                    game.with_here(|game, lp| {
                        let _connection = join_world(game, lp, hardcore);
                        let overworld = game.level(lp, "minecraft:overworld").unwrap();
                        assert_eq!(
                            overworld.is_hardcore(
                                &sunrise_client_gameplay::game::client_side::ClientAtRef {
                                    g: game,
                                    lp: &*lp
                                } as &dyn ClientHost
                            ),
                            Some(hardcore)
                        );
                        let elsewhere = mod_api::LevelRef::new(
                            overworld.epoch(),
                            mod_api::DimensionKey::NETHER,
                        );
                        assert_eq!(
                            elsewhere.is_hardcore(
                                &sunrise_client_gameplay::game::client_side::ClientAtRef {
                                    g: game,
                                    lp: &*lp
                                } as &dyn ClientHost
                            ),
                            None
                        );
                    });
                });
            }
        },
    );
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
