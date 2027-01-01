#![cfg(test)]
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use sunrise_gameplay_common::game::native_server::tests::Watcher;
#[cfg(test)]
#[path = "native_server/command_failure_tests.rs"]
pub(crate) mod command_failure_tests;
#[cfg(test)]
#[path = "native_server/command_shape_tests.rs"]
pub(crate) mod command_shape_tests;
#[cfg(test)]
#[path = "native_server/selector_tests.rs"]
pub(crate) mod selector_tests;
#[cfg(test)]
#[path = "native_server/sidebar_tests.rs"]
pub(crate) mod sidebar_tests;

#[cfg(test)]
pub(crate) mod tests {

    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1;

    use sunrise_gameplay_common::game::transactions::TransactionsGameExt;

    use sunrise_gameplay_common::game::native_server::tests::player_guest;

    use super::*;

    /// Box bounds come from mod code: one that is not finite reads no orb and never
    /// panics, and an inverted box reads what the ordered one does.
    #[test]
    #[ignore = "daily"]
    fn experience_orbs_refuse_bounds_that_are_not_finite_and_swap_an_inverted_box() {
        use mod_api::{ExperienceOrbWriteError, LevelReadError, LevelRef};
        use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
        let mut resources = None;
        let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            let at = sunrise_core::geometry::Vec3::new(1.0, 70.0, 1.0);
            let admit_orb = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                             lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                             id: u32| {
                let orb = sunrise_sim::entities::ExperienceOrb {
                    ground: sunrise_world::ground_support::GroundState::from_ground_flag(true),
                    no_gravity: true,
                    ..sunrise_sim::entities::ExperienceOrb::new(at, 3)
                };
                let kind = mod_api::__private::entity_types::EXPERIENCE_ORB;
                let base = sunrise_sim::store::base::EntityBase::new(
                    mod_api::EntityId::new(id).unwrap(),
                    kind,
                    Default::default(),
                    at,
                    sunrise_sim::store::base::DEFAULT_MAX_AIR,
                );
                let bounds = orb.bounds_at(at);
                sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
                    game,
                    lp,
                    base,
                    Default::default(),
                    bounds,
                    sunrise_sim::store::entity_store::FamilyBody::for_kind(kind),
                    &[],
                    true,
                    move |bodies, key| {
                        bodies.orbs.insert(key, orb);
                    },
                )
                .expect("an orb id is free in its level");
            };
            admit_orb(game, lp, 40);
            admit_orb(game, lp, 41);
            let overworld = game
                .level(lp, lp.common.lv.dim().id())
                .expect("active overworld handle");
            let visit_ids = |game: &sunrise_gameplay::game::ServerGame<'_>,
                             lp: &sunrise_gameplay::game::server_side::ServerTurn,
                             level: LevelRef,
                             min,
                             max| {
                let mut ids = Vec::new();
                let flow = level.visit_experience_orbs(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp },
                    min,
                    max,
                    &mut |orb| {
                        ids.push(orb.entity().id().get());
                        core::ops::ControlFlow::Continue(())
                    },
                )?;
                Ok::<_, LevelReadError>((flow, ids))
            };
            assert_eq!(
                visit_ids(&*game, lp, overworld, [0.0, 69.0, 0.0], [2.0, 71.0, 2.0]),
                Ok((core::ops::ControlFlow::Continue(()), vec![40, 41]))
            );
            // Early stop on ControlFlow::Break(()).
            let mut stopped = Vec::new();
            assert_eq!(
                overworld.visit_experience_orbs(
                    &sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    },
                    [0.0, 69.0, 0.0],
                    [2.0, 71.0, 2.0],
                    &mut |orb| {
                        stopped.push(orb.entity().id().get());
                        core::ops::ControlFlow::Break(())
                    }
                ),
                Ok(core::ops::ControlFlow::Break(()))
            );
            assert_eq!(stopped, [40]);

            for (min, max) in [
                ([f64::NAN, 69.0, 0.0], [2.0, 71.0, 2.0]),
                ([0.0, 69.0, 0.0], [2.0, f64::NAN, 2.0]),
                ([f64::NEG_INFINITY, 69.0, 0.0], [2.0, 71.0, 2.0]),
                ([0.0, 69.0, 0.0], [2.0, 71.0, f64::INFINITY]),
                ([f64::NEG_INFINITY; 3], [f64::INFINITY; 3]),
            ] {
                let mut called = false;
                assert_eq!(
                    overworld.visit_experience_orbs(
                        &sunrise_gameplay::game::server_side::ServerAtRef {
                            g: &*game,
                            lp: &*lp
                        },
                        min,
                        max,
                        &mut |_| {
                            called = true;
                            core::ops::ControlFlow::Continue(())
                        }
                    ),
                    Err(LevelReadError::Unavailable),
                    "{min:?} {max:?}"
                );
                assert!(!called, "refused visit must not invoke callback");
            }
            assert_eq!(
                visit_ids(&*game, lp, overworld, [2.0, 69.0, 0.0], [0.0, 71.0, 2.0]),
                Ok((core::ops::ControlFlow::Continue(()), vec![40, 41]))
            );
            assert_eq!(
                visit_ids(&*game, lp, overworld, [2.0, 71.0, 2.0], [0.0, 69.0, 0.0]),
                Ok((core::ops::ControlFlow::Continue(()), vec![40, 41]))
            );

            // Park the overworld by switching to the Nether: the overworld handle still visits,
            // narrows, reads and mutates its parked orbs.
            (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Nether
                && !game.common.options.execution_role.is_client())
            .then_some(lp.common.lv.dim())
            .filter(|_| {
                game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                    .is_ok()
            })
            .expect("entered Nether");
            let mut parked_orbs = Vec::new();
            assert_eq!(
                overworld.visit_experience_orbs(
                    &sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    },
                    [0.0, 69.0, 0.0],
                    [2.0, 71.0, 2.0],
                    &mut |orb| {
                        parked_orbs.push(orb);
                        core::ops::ControlFlow::Continue(())
                    }
                ),
                Ok(core::ops::ControlFlow::Continue(()))
            );
            assert_eq!(
                parked_orbs
                    .iter()
                    .map(|orb| orb.entity().id().get())
                    .collect::<Vec<_>>(),
                vec![40, 41]
            );
            let orb = parked_orbs[0];
            assert_eq!(game.experience_orb(lp, orb.entity()), Ok(Some(orb)));
            assert_eq!(
                orb.entity()
                    .position(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                Some([1.0, 70.0, 1.0])
            );
            assert_eq!(
                orb.value(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp
                }),
                Ok(3)
            );
            assert_eq!(
                orb.count(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp
                }),
                Ok(1)
            );
            assert_eq!(
                orb.age(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp
                }),
                Ok(0)
            );
            assert_eq!(
                orb.set_value(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    50_000
                ),
                Ok(())
            );
            assert_eq!(
                orb.set_count(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    4
                ),
                Ok(())
            );
            assert_eq!(
                orb.set_age(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    -12
                ),
                Ok(())
            );
            assert_eq!(
                orb.value(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp
                }),
                Ok(50_000)
            );
            assert_eq!(
                orb.count(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp
                }),
                Ok(4)
            );
            assert_eq!(
                orb.age(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp
                }),
                Ok(-12)
            );

            // Client side refuses with Unavailable.
            let role = game.options.execution_role;
            game.options.execution_role =
                sunrise_gameplay_common::game::execution_role::ExecutionRole::Client;
            assert_eq!(
                overworld.visit_experience_orbs(
                    &sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    },
                    [0.0, 69.0, 0.0],
                    [2.0, 71.0, 2.0],
                    &mut |_| { core::ops::ControlFlow::Continue(()) }
                ),
                Err(LevelReadError::Unavailable)
            );
            assert_eq!(
                game.experience_orb(lp, orb.entity()),
                Err(LevelReadError::Unavailable)
            );
            assert_eq!(
                orb.value(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp
                }),
                Err(LevelReadError::Unavailable)
            );
            assert_eq!(
                orb.set_value(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    1
                ),
                Err(ExperienceOrbWriteError::Unavailable)
            );
            game.options.execution_role = role;
        });
    }
    /// A mod's `announce` reaches the dedicated server's event stream and nothing else's.
    /// The integrated server thread keeps the launch configuration (`options.dedicated`) too,
    /// so it cannot be what decides.
    #[test]
    #[ignore = "daily"]
    fn server_events_are_posted_only_on_the_dedicated_role() {
        use sunrise_gameplay_common::game::execution_role::ExecutionRole;
        let mut resources = None;
        let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(&mut resources);
        let game = fixture.game_mut();
        game.options.dedicated = Some(Vec::new());
        for (role, posted) in [
            (ExecutionRole::DedicatedServer, true),
            (ExecutionRole::IntegratedServer, false),
            (ExecutionRole::Client, false),
        ] {
            game.options.execution_role = role;
            assert_eq!(
                game.native_server_event("Alex", 7, "hello"),
                posted,
                "{role:?}"
            );
        }
    }
    pub(crate) fn with_command_sources(
        test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>),
    ) {
        use sunrise_core::geometry::Vec3;
        use sunrise_level::{
            chunk::Chunk, chunk::block_entity::BlockEntity, command_block::CommandBlock,
        };
        sunrise_gameplay::game::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                game.build_registries();
                game.register_native_commands(lp);
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let state = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:command_block")
                    .unwrap();
                lp.common.lv.world.set(1, 64, 1, state).unwrap();
                lp.common.lv.world.block_entities.insert(
                    (1, 64, 1),
                    BlockEntity::CommandBlock(Box::new(CommandBlock {
                        command: "execute in minecraft:the_nether run origin".into(),
                        condition_met: true,
                        ..Default::default()
                    })),
                );
                let mut cart = sunrise_gameplay_common::game::minecarts::Minecart::new(
                    sunrise_gameplay_common::game::minecarts::CartKind::CommandBlock,
                    Vec3::new(1.0, 64.0, 1.0),
                );
                cart.command.command = "origin".into();
                let base = sunrise_sim::store::base::EntityBase::new(
                    mod_api::EntityId::new(99).unwrap(),
                    sunrise_gameplay_common::game::minecarts::cart_key(
                        sunrise_gameplay_common::game::minecarts::CartKind::CommandBlock,
                    ),
                    [0, 0, 0, 99],
                    Vec3::new(1.0, 64.0, 1.0),
                    sunrise_sim::store::base::DEFAULT_MAX_AIR,
                );
                game.admit_new_cart(lp, base, sunrise_sim::store::cold::ColdBase::new(), cart);
            });
            test(game);
        });
    }
    /// `ChunkWatchEvent`: the hub's records reach the mods in order, each
    /// with the player (entity id and UUID, even after they left) and the
    /// chunk in its level; a level the server doesn't hold is skipped.
    #[test]
    #[ignore = "daily"]
    fn the_hubs_chunk_watches_reach_the_mods_in_order() {
        use sunrise_sim::lan::chunk_watch::{
            ChunkWatch, ChunkWatchKind, ChunkWatchLog, LevelWatches,
        };
        let heard = std::sync::Arc::default();
        let mods = vec![mod_api::ModEntry::new(
            "watch",
            Box::new(Watcher(std::sync::Arc::clone(&heard))),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    sunrise_gameplay::game::server_side::native_item_places::tests::open_to_lan(
                        game, lp,
                    );
                    let here = lp.common.lv.dim().id();
                    let watch = |kind, chunk| ChunkWatch {
                        kind,
                        uuid: 127,
                        entity_id: 42,
                        chunk,
                    };
                    let run = |dimension: &str, watches| LevelWatches {
                        dimension: dimension.into(),
                        watches,
                    };
                    game.server.lan.as_mut().unwrap().hub.chunk_watches = ChunkWatchLog::new(vec![
                        run(
                            here,
                            vec![
                                watch(ChunkWatchKind::Watch, [1, 2]),
                                watch(ChunkWatchKind::Sent, [1, 2]),
                            ],
                        ),
                        run(
                            "minecraft:nowhere",
                            vec![watch(ChunkWatchKind::Unwatch, [0, 0])],
                        ),
                        run(here, vec![watch(ChunkWatchKind::Unwatch, [1, 2])]),
                    ]);
                    game.run_chunk_watches(lp);
                    assert!(
                        game.server
                            .lan
                            .as_ref()
                            .unwrap()
                            .hub
                            .chunk_watches
                            .is_empty()
                    );
                    assert_eq!(
                        *heard.lock().unwrap(),
                        [
                            ("watch", 42, 127, here, [1, 2]),
                            ("sent", 42, 127, here, [1, 2]),
                            ("unwatch", 42, 127, here, [1, 2]),
                        ]
                    );
                });
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn panicking_command_executors_keep_other_usages_and_only_undo_journaled_writes() {
        sunrise_gameplay_common::game::in_own_process(
            "cut_layout::game::native_server::tests::panicking_command_executors_keep_other_usages_and_only_undo_journaled_writes",
            || {
                use std::sync::atomic::AtomicUsize;
                const JOURNALED: [i32; 3] = [2, 70, 2];
                const UNJOURNALED: [i32; 3] = [3, 70, 2];
                const ABANDONED: [i32; 3] = [4, 70, 2];
                const REFUSED: [i32; 3] = [5, 70, 2];
                struct Executors(Arc<AtomicUsize>);
                #[mod_api::__subscriptions]
                impl mod_api::Hooks for Executors {
                    fn register_commands(
                        &self,
                        _: &mut dyn mod_api::ServerHost,
                        event: &mut mod_api::RegisterCommandsEvent<'_>,
                    ) {
                        for (usage, pos, opens_root) in [
                            ("journalboom", JOURNALED, false),
                            ("plainboom", UNJOURNALED, false),
                            ("rootboom", ABANDONED, true),
                            ("ordinaryfailure", REFUSED, true),
                        ] {
                            let refuses = self.0.clone();
                            event.commands.push(mod_api::Command::new(usage).executes(
                                move |host, _, _| {
                                    let mutate = |host: &mut dyn mod_api::ServerHost| {
                                        let level = host.level("minecraft:overworld").unwrap();
                                        let state = host.block_state_id("minecraft:stone").unwrap();
                                        if level.set_block(
                                            host,
                                            pos,
                                            state,
                                            mod_api::BlockUpdateFlags::NONE,
                                        ) != Ok(true)
                                        {
                                            return Err(
                                                mod_api::Text::literal("block not placed").into()
                                            );
                                        }
                                        if usage == "ordinaryfailure" {
                                            refuses.fetch_add(1, Ordering::Relaxed);
                                            return Err(
                                                mod_api::Text::literal("ordinary failure").into()
                                            );
                                        }
                                        panic!("executor regression panic");
                                    };
                                    if opens_root {
                                        let res = mod_api::HostTransaction::transaction(
                                            host,
                                            |host, _| {
                                                mod_api::HostTransaction::transaction(
                                                    host,
                                                    |host, _| mutate(host),
                                                )
                                                .map_err(|e| match e {
                                                    mod_api::TransactionError::Aborted(msg) => msg,
                                                    _ => mod_api::Text::literal("tx failed").into(),
                                                })
                                            },
                                        );
                                        match res {
                                            Ok(()) => Ok(0),
                                            Err(mod_api::TransactionError::Aborted(msg)) => {
                                                Err(msg)
                                            }
                                            Err(_) => {
                                                Err(mod_api::Text::literal("tx failed").into())
                                            }
                                        }
                                    } else {
                                        mutate(host).map(|()| 0)
                                    }
                                },
                            ));
                        }
                        event
                            .commands
                            .push(mod_api::Command::new("worksagain").executes(|_, _, _| Ok(7)));
                    }
                }
                let refuses = Arc::new(AtomicUsize::new(0));
                mod_platform::testing::with_mods(
                    vec![mod_api::ModEntry::new(
                        "executor_owner",
                        Box::new(Executors(refuses.clone())),
                    )]
                    .into(),
                    || {
                        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
                            game.with_turn(|game, lp| {
                                game.options.dedicated = Some(Vec::new());
                                lp.common.lv.world.chunks.insert(
                                    (0, 0),
                                    Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                                );
                                let air = lp.common.lv.world.block(
                                    JOURNALED[0],
                                    JOURNALED[1],
                                    JOURNALED[2],
                                );
                                let stone = game
                                    .pack
                                    .assets
                                    .registry
                                    .default_state("minecraft:stone")
                                    .unwrap();
                                game.build_registries();
                                game.build_native_commands(lp, &[]);

                                game.storage_transaction(lp, |game, lp, outer| {
                                    let (failure, outcome) =
                                        game.recording_command_outcome(lp, |game, lp| {
                                            game.execute_line(
                                                lp,
                                                "journalboom",
                                                game.server_source(lp),
                                            )
                                        });
                                    assert_eq!(failure.unwrap_err().key, "command.failed");
                                    assert_eq!(outcome, None);
                                    assert_eq!(
                                        lp.common.lv.world.block(
                                            JOURNALED[0],
                                            JOURNALED[1],
                                            JOURNALED[2]
                                        ),
                                        air
                                    );
                                    assert!(mod_api::ServerHost::transaction_matches(
                                        &sunrise_gameplay::game::server_side::ServerAt {
                                            g: &mut *game,
                                            lp: &mut *lp,
                                        },
                                        Some(outer)
                                    ));
                                    Ok::<_, ()>(())
                                })
                                .unwrap();
                                let failure = game
                                    .execute_line(lp, "plainboom", game.server_source(lp))
                                    .unwrap_err();
                                assert!(failure.unexpected);
                                assert_eq!(
                                    lp.common.lv.world.block(
                                        UNJOURNALED[0],
                                        UNJOURNALED[1],
                                        UNJOURNALED[2]
                                    ),
                                    stone
                                );

                                let failure = game
                                    .execute_line(lp, "rootboom", game.server_source(lp))
                                    .unwrap_err();
                                assert!(failure.unexpected);
                                assert!(!game.has_open_transaction());
                                assert_eq!(
                                    lp.common.lv.world.block(
                                        ABANDONED[0],
                                        ABANDONED[1],
                                        ABANDONED[2]
                                    ),
                                    air
                                );

                                game.build_native_commands(lp, &[]);
                                for usage in ["journalboom", "rootboom"] {
                                    assert_eq!(
                                        game.execute_line(lp, usage, game.server_source(lp))
                                            .unwrap_err()
                                            .key,
                                        "command.unknown.command"
                                    );
                                }
                                assert_eq!(
                                    game.execute_line(lp, "worksagain", game.server_source(lp)),
                                    Ok(7)
                                );
                                for _ in 0..2 {
                                    assert_eq!(
                                        game.execute_line(
                                            lp,
                                            "ordinaryfailure",
                                            game.server_source(lp)
                                        )
                                        .unwrap_err()
                                        .message
                                        .plain(),
                                        "ordinary failure"
                                    );
                                    assert!(!game.has_open_transaction());
                                    assert_eq!(
                                        lp.common
                                            .lv
                                            .world
                                            .block(REFUSED[0], REFUSED[1], REFUSED[2]),
                                        air
                                    );
                                }
                                assert_eq!(refuses.load(Ordering::Relaxed), 2);
                                assert_eq!(
                                    mod_api::__private::take_hook_panics(),
                                    [mod_api::__private::HookPanicReport {
                                        mod_id: "executor_owner",
                                        hook: "command_executor",
                                    }; 3]
                                );
                            });
                        })
                    },
                );
            },
        );
    }
    #[test]
    #[ignore = "daily"]
    fn native_unauthorized_commands_never_reach_the_listener() {
        sunrise_gameplay_common::game::in_own_process(
            "cut_layout::game::native_server::tests::native_unauthorized_commands_never_reach_the_listener",
            || {
                struct Commands(Arc<Mutex<Vec<mod_api::CommandInvocation>>>);
                #[mod_api::__subscriptions]
                impl mod_api::Hooks for Commands {
                    fn register_commands(
                        &self,
                        _: &mut dyn mod_api::ServerHost,
                        event: &mut mod_api::RegisterCommandsEvent<'_>,
                    ) {
                        event.commands.extend(
                            [
                                mod_api::Command::op("foo [value:integer]", 4),
                                mod_api::Command::new("foo bar"),
                                mod_api::Command::op("choice <a:integer>", 4),
                                mod_api::Command::new("choice <a:integer> bar"),
                                mod_api::Command::new("choice <b:word>"),
                            ]
                            .map(|command| {
                                let heard = self.0.clone();
                                command.executes(move |_, _, invocation| {
                                    heard.lock().unwrap().push(invocation.clone());
                                    Ok(1)
                                })
                            }),
                        );
                    }
                }
                let heard = Arc::new(Mutex::new(Vec::new()));
                let mods = vec![mod_api::ModEntry::new(
                    "commands",
                    Box::new(Commands(heard.clone())),
                )]
                .into();
                mod_platform::testing::with_mods(mods, || {
                    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
                        game.with_turn(|game, lp| {
                        sunrise_gameplay::game::server_side::native_item_places::tests::open_to_lan(
                            game, lp,
                        );
                        game.register_native_commands(lp);
let key = sunrise_sim::lan::PlayerSlab::allocate(
    &mut game.server.players,
    sunrise_sim::lan::ActorIdentity {
        conn: 1,
        uuid: 123,
        entity_id: 1,
        fake: false,
        name: "guest".into(),
    },
)
.unwrap();
                        let mut g = player_guest();
                        g.player = key;
                        let server = &mut game.server;
                        server
                            .lan
                            .as_mut()
                            .unwrap()
                            .hub
                            .guests
                            .push(g, &mut server.players);
                        for line in ["foo", "foo 7", "foo nope"] {
                            assert_eq!(game.perform_native_command(lp, 1, 0, line, false), Some(false));
                        }
                        assert!(
                            heard.lock().unwrap().is_empty(),
                            "denied usages must not call a mod"
                        );
                        assert_eq!(
                            game.perform_native_command(lp, 1, 0, "foo bar", false),
                            Some(true)
                        );
                        assert_eq!(game.perform_native_command(lp, 1, 4, "foo", false), Some(true));
                        assert_eq!(
                            game.perform_native_command(lp, 1, 4, "foo 7", false),
                            Some(true)
                        );
                        for line in ["choice 7", "choice 7 bar", "choice text"] {
                            assert_eq!(game.perform_native_command(lp, 1, 0, line, false), Some(true));
                        }
                        let heard = heard.lock().unwrap();
                        assert_eq!(heard.len(), 6);
                        assert_eq!(heard[0].literals, ["foo", "bar"]);
                        assert_eq!(heard[1].literals, ["foo"]);
                        assert!(heard[1].arguments.is_empty());
                        assert_eq!(heard[2].literals, ["foo"]);
                        assert_eq!(
                            heard[2].argument("value"),
                            Some(&mod_api::CommandArgumentValue::Integer(7))
                        );
                        assert_eq!(heard[3].literals, ["choice"]);
                        assert!(heard[3].argument("a").is_none());
                        assert_eq!(
                            heard[3].argument("b"),
                            Some(&mod_api::CommandArgumentValue::String("7".into()))
                        );
                        assert_eq!(heard[4].literals, ["choice", "bar"]);
                        assert_eq!(
                            heard[4].argument("a"),
                            Some(&mod_api::CommandArgumentValue::Integer(7))
                        );
                        assert_eq!(heard[5].literals, ["choice"]);
                        assert_eq!(
                            heard[5].argument("b"),
                            Some(&mod_api::CommandArgumentValue::String("text".into()))
                        );
                    });
                    });
                });
            },
        );
    }
}

#[cfg(test)]
pub(crate) mod fake_action_tests {

    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt6;

    use sunrise_gameplay_common::game::native_server::fake_action_tests::on_top;

    use sunrise_gameplay::game::native_server::fake_action_tests::fake;

    use sunrise_gameplay::game::native_server::fake_action_tests::held;

    use sunrise_gameplay::game::native_server::fake_action_tests::place;

    use sunrise_gameplay::game::native_server::fake_action_tests::trader;

    use sunrise_gameplay::game::native_server::fake_action_tests::zombie;

    use mod_api::PlayerAction;
    use mod_api::{ActionOutcome, ActionRefused, FakeEffect};

    use mod_api::Hand;

    use sunrise_items::items::ItemStack;

    use sunrise_gameplay_common::game::SideGame as _;
    use sunrise_gameplay_common::game::{
        boats_common::Boat, minecarts::CART_KEY_Y, minecarts::CartKind, minecarts::Minecart,
        minecarts::cart_key,
    };
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
    };

    fn entity_key(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<EntityKey> {
        lp.common
            .lv
            .store
            .by_id(mod_api::EntityId::new(id)?)?
            .entity_key()
    }

    /// A fake player's use on a trader frees it again: the session the use
    /// opened closes through the merchant's own close path, so the trader is
    /// not left trading and the next use opens it as the first did.
    #[test]
    #[ignore = "daily"]
    fn a_trader_a_fake_player_used_trades_with_the_next_one() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let (player, ..) = fake(game, lp, Some("minecraft:stick"), 0);
                let id = 6000;
                let target = trader(game, lp, id, [2.5, 64.0, 0.5]);
                let interact = PlayerAction::InteractOn {
                    hand: Hand::Main,
                    target,
                    location: [0.0, 0.5, 0.0],
                };
                assert_eq!(
                    game.player_perform_action(lp, player, interact),
                    Ok(ActionOutcome::Consumed)
                );
                let mob = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .get(entity_key(lp, id).unwrap())
                    .unwrap();
                // With no offers the menu never opens, and this test would say nothing.
                let offers = mob.extra.trade.as_ref().map_or(0, |t| t.offers.len());
                assert!(offers > 0, "a wandering trader has offers");
                assert!(!mob.extra.flag2, "the trader is not left trading");
                assert!(
                    lp.common.pl.station.is_none(),
                    "the session is not left open"
                );
                assert_eq!(
                    game.player_perform_action(lp, player, interact),
                    Ok(ActionOutcome::Consumed),
                    "the next use opens it again",
                );
            });
        });
    }
    /// A chest minecart, a hopper minecart and a chest boat: the items stay
    /// on the vehicle, and the menu's stand-in is out of the level, where a
    /// transfer would edit it instead of the vehicle.
    #[test]
    #[ignore = "daily"]
    fn a_vehicles_chest_a_fake_player_used_keeps_its_items_and_no_stand_in() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let (player, fake_conn, _) = fake(game, lp, None, 0);
                let at = sunrise_core::geometry::Vec3::new(2.5, 64.0, 0.5);
                let diamonds = Some(ItemStack::new("minecraft:diamond", 5));
                let mut vehicles = Vec::new();
                for (id, kind) in [(6100, CartKind::Chest), (6101, CartKind::Hopper)] {
                    let mut cart = Minecart::new(kind, at);
                    cart.items[3] = diamonds.clone();
                    vehicles.push((id, false));
                    let base = EntityBase::new(
                        mod_api::EntityId::new(id).unwrap(),
                        cart_key(kind),
                        [0, 0, 0, id as i32],
                        at,
                        DEFAULT_MAX_AIR,
                    );
                    game.admit_new_cart(lp, base, ColdBase::new(), cart);
                }
                let mut boat = Boat::new("oak".into(), at, 0.0).with_chest();
                boat.items[3] = diamonds.clone();
                // ChestBoat.interact opens the chest for a sneaking player.
                vehicles.push((6102, true));
                let base = EntityBase::new(
                    mod_api::EntityId::new(6102).unwrap(),
                    boat.kind(),
                    [0, 0, 0, 6102],
                    at,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_boat(lp, base, ColdBase::new(), boat);

                for (id, sneaking) in vehicles {
                    let target = mod_api::EntityRef::new(
                        game.native_lifecycle.epoch().unwrap(),
                        mod_api::EntityId::new(id).unwrap(),
                        mod_api::Incarnation::ENTITY,
                    );
                    let interact = PlayerAction::InteractOn {
                        hand: Hand::Main,
                        target,
                        location: [0.0, 0.5, 0.0],
                    };
                    // Twice: the second use is the next one finding it as it was.
                    for _ in 0..2 {
                        let fake_key = game
                            .server
                            .lan
                            .as_ref()
                            .unwrap()
                            .hub
                            .guest(fake_conn)
                            .unwrap()
                            .player;
                        game.server
                            .players
                            .get_mut(fake_key)
                            .unwrap()
                            .body_parts()
                            .presence
                            .sneaking = sneaking;
                        assert_eq!(
                            game.player_perform_action(lp, player, interact),
                            Ok(ActionOutcome::Consumed)
                        );
                        let key = (i32::MAX - 15, CART_KEY_Y, id as i32);
                        assert!(
                            lp.common.lv.world.block_entities.get(&key).is_none(),
                            "vehicle {id} left a stand-in",
                        );
                        assert!(lp.common.pl.container.is_none());
                        let vehicle = entity_key(lp, id).unwrap();
                        let items = lp
                            .common
                            .lv
                            .bodies
                            .carts
                            .get(vehicle)
                            .map(|c| &c.items)
                            .or_else(|| lp.common.lv.bodies.boats.get(vehicle).map(|b| &b.items))
                            .unwrap();
                        assert_eq!(items[3], diamonds, "vehicle {id} lost its items");
                    }
                }
            })
        });
    }
    /// A real guest keeps its vehicle menu over a cart a fake player then
    /// uses: the refused open closes only a stand-in nobody is looking at,
    /// and the staging does not reset what the viewer's menu is editing.
    #[test]
    #[ignore = "daily"]
    fn a_viewer_keeps_the_vehicle_menu_a_fake_player_used() {
        use sunrise_level::containers::BlockEntity;
        use sunrise_sim::lan::menu::Slots;
        use {
            sunrise_gameplay_common::game::minecarts::CART_KEY_Y,
            sunrise_gameplay_common::game::minecarts::CartKind,
            sunrise_gameplay_common::game::minecarts::Minecart,
        };
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let (player, fake_conn, real_conn) = fake(game, lp, None, 0);
                let at = sunrise_core::geometry::Vec3::new(2.5, 64.0, 0.5);
                let mut cart = Minecart::new(CartKind::Chest, at);
                cart.items[3] = Some(ItemStack::new("minecraft:diamond", 5));
                let base = EntityBase::new(
                    mod_api::EntityId::new(6110).unwrap(),
                    cart_key(CartKind::Chest),
                    [0, 0, 0, 6110],
                    at,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_cart(lp, base, ColdBase::new(), cart);
                let gi = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guests
                    .iter()
                    .position(|g| g.conn == real_conn)
                    .unwrap();
                let real_key = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(real_conn)
                    .unwrap()
                    .player;
                game.server
                    .players
                    .get_mut(real_key)
                    .unwrap()
                    .body_parts()
                    .body
                    .set_position([0.5, 64.0, 0.5]);
                assert_eq!(
                    game.guest_interact(lp, real_conn, gi, 6110, Hand::Main, [2.5, 64.5, 0.5]),
                    Ok(true),
                    "the guest's use opens the vehicle's menu",
                );
                let key = (i32::MAX - 15, CART_KEY_Y, 6110);
                let viewer = |game: &sunrise_gameplay::game::ServerGame<'_>| {
                    game.server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guest(real_conn)
                        .unwrap()
                        .menu
                        .as_ref()
                        .is_some_and(|m| m.slots == Slots::Block(key))
                };
                assert!(viewer(game), "the guest's use opened the vehicle's menu");
                assert!(lp.common.lv.world.block_entities.contains_key(&key));
                // The viewer's live edit: its menu's clicks write through to the
                // stand-in (`source.write` after every click).
                let emerald = Some(ItemStack::new("minecraft:emerald", 2));
                if let Some(sunrise_level::containers::BlockEntity::Chest(items)) =
                    lp.common.lv.world.block_entities.get_mut(&key)
                {
                    items[4] = emerald.clone();
                }
                let target = mod_api::EntityRef::new(
                    game.native_lifecycle.epoch().unwrap(),
                    mod_api::EntityId::new(6110).unwrap(),
                    mod_api::Incarnation::ENTITY,
                );
                assert_eq!(
                    game.player_perform_action(
                        lp,
                        player,
                        PlayerAction::InteractOn {
                            hand: Hand::Main,
                            target,
                            location: [0.0, 0.5, 0.0],
                        },
                    ),
                    Ok(ActionOutcome::Consumed)
                );
                assert!(viewer(game), "the fake's use kept the viewer's menu");
                assert!(
                    lp.common.lv.world.block_entities.contains_key(&key),
                    "the fake's use kept the stand-in the menu backs",
                );
                let BlockEntity::Chest(items) = &lp.common.lv.world.block_entities[&key] else {
                    unreachable!()
                };
                assert_eq!(items[3], Some(ItemStack::new("minecraft:diamond", 5)));
                assert_eq!(items[4], emerald, "the staging kept the viewer's edit");
                game.guest_close_all(lp, real_conn);
                assert!(!lp.common.lv.world.block_entities.contains_key(&key));
                let items = &lp
                    .common
                    .lv
                    .bodies
                    .carts
                    .get(entity_key(lp, 6110).unwrap())
                    .unwrap()
                    .items;
                assert_eq!(
                    items[3],
                    Some(ItemStack::new("minecraft:diamond", 5)),
                    "the viewer's close put the items back",
                );
                assert_eq!(items[4], emerald, "the viewer's edit reached the vehicle");
                assert!(
                    game.server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guest(fake_conn)
                        .unwrap()
                        .menu
                        .is_none()
                );
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn scoped_fake_use_returns_items_and_restores_persistent_state() {
        use mod_api::PlayerActionSetup;
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let (player, conn, _) = fake(game, lp, Some("minecraft:diamond"), 1);
                let host = game.server.lan.as_ref().unwrap();
                let record = game.server.players.by_conn_mut(host, conn).unwrap();
                record.common.selected = 3;
                record.common.inventory[3] = Some(ItemStack::new("minecraft:emerald", 4));
                record.common.offhand = Some(ItemStack::new("minecraft:apple", 2));
                let fake_key = game
                    .server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(conn, |guest| guest.player)
                    .unwrap();
                game.server
                    .players
                    .get_mut(fake_key)
                    .unwrap()
                    .common
                    .previous_mode = Some(sunrise_core::game_mode::GameMode::Spectator);
                let mut body = game.server.players.get_mut(fake_key).unwrap().body_parts();
                *body.yaw = 31.0;
                *body.pitch = 12.0;
                body.presence.sneaking = true;
                body.body.motion_mut().unwrap().shift_key_down = true;
                game.server
                    .players
                    .by_conn_mut(game.server.lan.as_ref().unwrap(), conn)
                    .unwrap()
                    .common
                    .cooldowns
                    .add("minecraft:bucket".into(), 100);
                let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
                let mob = sunrise_sim::mobs::Mob::new(kind, 0.0);
                let base = EntityBase::new(
                    mod_api::EntityId::new(5000).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, 5000],
                    sunrise_core::geometry::Vec3::new(2.0, 64.0, 0.5),
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, base, ColdBase::new(), mob);
                let target = game.entity(lp, 5000).unwrap();
                let setup = PlayerActionSetup::new(
                    Some(sunrise_gameplay_common::game::api_values::test_snapshot(
                        &ItemStack::new("minecraft:bucket", 2),
                    )),
                    [0.5, 64.0 + f64::from(1.62_f32), 0.5],
                    170.0,
                    -15.0,
                    false,
                );
                let action = PlayerAction::InteractOn {
                    hand: Hand::Main,
                    target,
                    location: [0.0, 0.5, 0.0],
                };
                let result = player
                    .perform_action_scoped(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        action,
                        setup,
                    )
                    .unwrap();
                assert_eq!(result.outcome, ActionOutcome::Consumed);
                assert_eq!(
                    result.held,
                    Some(sunrise_gameplay_common::game::api_values::test_snapshot(
                        &ItemStack::new("minecraft:bucket", 1)
                    ))
                );
                assert_eq!(
                    result.other,
                    vec![sunrise_gameplay_common::game::api_values::test_snapshot(
                        &ItemStack::new("minecraft:milk_bucket", 1)
                    )]
                );
                let guest = game.server.lan.as_ref().unwrap().hub.guest(conn).unwrap();
                let record = game.server.players.get(guest.player).unwrap();
                let body = record.body_view();
                assert_eq!(body.body.position(), [0.5, 64.0, 0.5]);
                assert_eq!(
                    (
                        body.yaw,
                        body.pitch,
                        record.common.selected,
                        record.mode_view().game_mode()
                    ),
                    (31.0, 12.0, 3, 1)
                );
                assert_eq!(
                    record.common.previous_mode,
                    Some(sunrise_core::game_mode::GameMode::Spectator)
                );
                assert_eq!(
                    record.common.offhand,
                    Some(ItemStack::new("minecraft:apple", 2))
                );
                assert_eq!(
                    record.common.inventory[3],
                    Some(ItemStack::new("minecraft:emerald", 4))
                );
                assert!(body.presence.sneaking && body.body.motion().unwrap().shift_key_down);
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                assert_eq!(game.fake_player(lp, level, 2, "fake"), Some(player));
                // The original cooldown is still in force, not the temporary action's timer.
                assert!(
                    game.server
                        .players
                        .by_conn(game.server.lan.as_ref().unwrap(), conn)
                        .unwrap()
                        .common
                        .cooldowns
                        .is_on_cooldown("minecraft:bucket")
                );
                assert_eq!(game.server.lan.as_ref().unwrap().hub.guests.len(), 2);
            });
        });
    }
    /// A scoped action's hook reads the fake's ender chest and writes a slot, and both are kept.
    #[test]
    #[ignore = "daily"]
    fn scoped_fake_use_keeps_the_ender_chest_in_reach_and_keeps_its_writes() {
        use mod_api::{Flow, Hooks, HostSide, PlayerActionSetup, PlayerRef, RightClickBlockEvent};
        use std::sync::{Arc, Mutex};
        #[derive(Default)]
        struct EnderUse {
            actor: Arc<Mutex<Option<PlayerRef>>>,
            read: Arc<Mutex<Option<Vec<u32>>>>,
            written: Arc<Mutex<Option<bool>>>,
        }
        #[mod_api::sunrise_mod]
        impl Hooks for EnderUse {
            fn right_click_block(&self, host: HostSide, event: &mut RightClickBlockEvent) -> Flow {
                let HostSide::Server(host) = host else {
                    panic!("server action");
                };
                let player = self.actor.lock().unwrap().unwrap();
                *self.read.lock().unwrap() = player
                    .with_ender_chest(&*host, |view| view.iter().map(|(slot, _)| slot).collect());
                let emeralds = host.item_from_snbt(r#"{id:"minecraft:emerald",count:3}"#);
                *self.written.lock().unwrap() =
                    emeralds.map(|stack| player.set_ender_chest_slot(host, 1, Some(stack)).is_ok());
                *event.cancellation_result = mod_api::InteractionResult::Fail;
                Flow::Cancel
            }
        }
        let (actor, read, written) = (Arc::default(), Arc::default(), Arc::default());
        let listener = EnderUse {
            actor: Arc::clone(&actor),
            read: Arc::clone(&read),
            written: Arc::clone(&written),
        };
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new("ender-use", Box::new(listener))].into(),
            || {
                sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
                    game.with_turn(|game, lp| {
                        let (player, conn, _) = fake(game, lp, Some("minecraft:diamond"), 0);
                        *actor.lock().unwrap() = Some(player);
                        let pearls = ItemStack::new("minecraft:ender_pearl", 16);
                        let host = game.server.lan.as_ref().unwrap();
                        game.server
                            .players
                            .by_conn_mut(host, conn)
                            .unwrap()
                            .server
                            .ender_items[0] = Some(pearls.clone());
                        let setup = PlayerActionSetup::new(
                            Some(sunrise_gameplay_common::game::api_values::test_snapshot(
                                &ItemStack::new("minecraft:oak_log", 1),
                            )),
                            [0.5, 64.0 + f64::from(1.62_f32), 0.5],
                            0.0,
                            90.0,
                            false,
                        );
                        player
                            .perform_action_scoped(
                                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                                on_top([1, 63, 0]),
                                setup,
                            )
                            .unwrap();
                        assert_eq!(*read.lock().unwrap(), Some(vec![0]), "the hook read slot 0");
                        assert_eq!(*written.lock().unwrap(), Some(true), "the write succeeded");
                        let guest = game.server.lan.as_ref().unwrap().hub.guest(conn).unwrap();
                        let ender = &game
                            .server
                            .players
                            .get(guest.player)
                            .unwrap()
                            .server
                            .ender_items;
                        assert_eq!(ender.len(), 27);
                        assert_eq!(ender[0], Some(pearls));
                        assert_eq!(ender[1], Some(ItemStack::new("minecraft:emerald", 3)));
                    });
                });
            },
        );
    }
    /// An armor stand holding a saved item this build doesn't have hands it to a scoped action:
    /// the stack can't cross, so it goes back into the world where the fake stood, unchanged,
    /// with the default pickup delay, and the result counts it instead of panicking.
    #[test]
    #[ignore = "daily"]
    fn scoped_fake_use_returns_an_unrepresentable_stack_to_the_world() {
        use mod_api::PlayerActionSetup;
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let (player, _, _) = fake(game, lp, None, 0);
                let pos = sunrise_core::geometry::Vec3::new(2.0, 64.0, 0.5);
                let mut stand = sunrise_sim::entities::ArmorStand::new(pos, 0.0);
                stand.equipment[0] = Some(ItemStack::new("test:missing", 1));
                let base = EntityBase::new(
                    mod_api::EntityId::new(5001).unwrap(),
                    mod_api::__private::entity_types::ARMOR_STAND,
                    [0, 0, 0, 5001],
                    pos,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_armor_stand(lp, base, ColdBase::new(), stand);
                let target = game.entity(lp, 5001).unwrap();
                let setup = PlayerActionSetup::new(
                    None,
                    [0.5, 64.0 + f64::from(1.62_f32), 0.5],
                    90.0,
                    0.0,
                    false,
                );
                let action = PlayerAction::InteractOn {
                    hand: Hand::Main,
                    target,
                    location: [0.0, 1.5, 0.0],
                };
                let dropped = lp.common.lv.bodies.items.iter().len();
                let result = player
                    .perform_action_scoped(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        action,
                        setup,
                    )
                    .unwrap();
                assert_eq!(result.outcome, ActionOutcome::Consumed);
                assert_eq!((result.held, result.other.len()), (None, 0));
                assert_eq!(result.unrepresentable, 1);
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .armor_stands
                        .get(entity_key(lp, 5001).unwrap())
                        .unwrap()
                        .equipment[0],
                    None
                );
                assert_eq!(lp.common.lv.bodies.items.iter().len(), dropped + 1);
                let (item_key, item) = lp.common.lv.bodies.items.iter().last().unwrap();
                let item_at = lp.common.lv.store.base(item_key).unwrap().position();
                assert_eq!(item.stack, ItemStack::new("test:missing", 1));
                assert_eq!(item.pickup_delay, 10);
                assert_eq!((item_at.x, item_at.z), (0.5, 0.5));
            });
        });
    }
    /// A join listener that keeps item entities out discards the returned stack as it would any
    /// drop: no item entity is left, and the result does not count it.
    #[test]
    #[ignore = "daily"]
    fn a_vetoed_return_is_not_counted() {
        use mod_api::{EntityJoinLevelEvent, Flow, Hooks, PlayerActionSetup, ServerHost};
        struct KeepItemsOut;
        #[mod_api::__subscriptions]
        impl Hooks for KeepItemsOut {
            fn entity_join_level(
                &self,
                _: &mut dyn ServerHost,
                event: &mut EntityJoinLevelEvent<'_>,
            ) -> Flow {
                if event.kind == "minecraft:item" {
                    Flow::Cancel
                } else {
                    Flow::Continue
                }
            }
        }
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "keep-items-out",
            Box::new(KeepItemsOut),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    let (player, _, _) = fake(game, lp, None, 0);
                    let pos = sunrise_core::geometry::Vec3::new(2.0, 64.0, 0.5);
                    let mut stand = sunrise_sim::entities::ArmorStand::new(pos, 0.0);
                    stand.equipment[0] = Some(ItemStack::new("test:missing", 1));
                    let base = EntityBase::new(
                        mod_api::EntityId::new(5001).unwrap(),
                        mod_api::__private::entity_types::ARMOR_STAND,
                        [0, 0, 0, 5001],
                        pos,
                        DEFAULT_MAX_AIR,
                    );
                    game.admit_new_armor_stand(lp, base, ColdBase::new(), stand);
                    let target = game.entity(lp, 5001).unwrap();
                    let setup = PlayerActionSetup::new(
                        None,
                        [0.5, 64.0 + f64::from(1.62_f32), 0.5],
                        90.0,
                        0.0,
                        false,
                    );
                    let action = PlayerAction::InteractOn {
                        hand: Hand::Main,
                        target,
                        location: [0.0, 1.5, 0.0],
                    };
                    let dropped = lp.common.lv.bodies.items.iter().len();
                    let result = player
                        .perform_action_scoped(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            action,
                            setup,
                        )
                        .unwrap();
                    assert_eq!(result.outcome, ActionOutcome::Consumed);
                    assert_eq!((result.held, result.other.len()), (None, 0));
                    assert_eq!(result.unrepresentable, 0, "the vetoed stack is not counted");
                    assert_eq!(
                        lp.common
                            .lv
                            .bodies
                            .armor_stands
                            .get(entity_key(lp, 5001).unwrap())
                            .unwrap()
                            .equipment[0],
                        None
                    );
                    assert_eq!(
                        lp.common.lv.bodies.items.iter().len(),
                        dropped,
                        "no item entity is left"
                    );
                });
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn scoped_fake_use_restores_the_persistent_menu_owner() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let (player, conn, _) = fake(game, lp, Some("minecraft:diamond"), 1);
                let mut menu = Box::new(sunrise_sim::menu::Menu::new(
                    sunrise_sim::menu::Kind::Inventory,
                ));
                menu.carried = Some(ItemStack::new("minecraft:stick", 3));
                let owner = (&*menu) as *const sunrise_sim::menu::Menu;
                *game.guest_menus_mut(lp, conn).unwrap().crafting.inventory = Some(menu);
                place(game, lp, [1, 64, 0], "minecraft:chest");
                let setup = mod_api::PlayerActionSetup::new(
                    Some(sunrise_gameplay_common::game::api_values::test_snapshot(
                        &ItemStack::new("minecraft:oak_log", 1),
                    )),
                    [0.5, 64.0 + f64::from(1.62_f32), 0.5],
                    0.0,
                    90.0,
                    false,
                );
                let result = game
                    .player_perform_action_scoped(lp, player, on_top([1, 64, 0]), setup)
                    .unwrap();
                assert_eq!(
                    result.outcome,
                    ActionOutcome::EffectBlocked(FakeEffect::Menu)
                );
                let restored = game
                    .guest_menus(lp, conn)
                    .unwrap()
                    .crafting
                    .inventory
                    .as_ref()
                    .unwrap();
                assert_eq!((&**restored) as *const sunrise_sim::menu::Menu, owner);
                assert_eq!(restored.carried, Some(ItemStack::new("minecraft:stick", 3)));
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn fake_entity_interaction_checks_targets_and_does_not_use_items_in_air() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let (player, ..) = fake(game, lp, Some("minecraft:ender_pearl"), 0);
                let near = zombie(game, lp, 5000, [2.0, 64.0, 0.5]);
                let far = zombie(game, lp, 5001, [20.0, 64.0, 0.5]);
                let interact = |target| PlayerAction::InteractOn {
                    hand: Hand::Main,
                    target,
                    location: [0.0; 3],
                };
                assert_eq!(
                    game.player_perform_action(lp, player, interact(near)),
                    Ok(ActionOutcome::Passed)
                );
                assert_eq!(
                    held(game, 2),
                    Some(ItemStack::new("minecraft:ender_pearl", 1))
                );
                assert_eq!(lp.common.lv.bodies.projectiles.iter().len(), 0);
                assert_eq!(
                    game.player_perform_action(lp, player, interact(far)),
                    Err(ActionRefused::OutOfReach)
                );
                let own = player.body(&game.at_ref(lp)).unwrap().entity();
                assert_eq!(
                    game.player_perform_action(lp, player, interact(own)),
                    Err(ActionRefused::InvalidTarget)
                );
                let stale = mod_api::EntityRef::new(
                    mod_api::WorldEpoch::new(0),
                    near.id(),
                    mod_api::Incarnation::ENTITY,
                );
                assert_eq!(
                    game.player_perform_action(lp, player, interact(stale)),
                    Err(ActionRefused::InvalidTarget)
                );
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn mob_target_setters_refuse_persistent_and_acting_fakes() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let (player, conn, _) = fake(game, lp, None, 0);
                let entity = zombie(game, lp, 5000, [2.0, 64.0, 0.5]);
                let mob = game.mob(lp, entity).unwrap();
                let me = player.body(&game.at_ref(lp)).unwrap().entity();
                let target = game.living(lp, me).unwrap();
                assert!(!mob.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(target)
                ));
                assert_eq!(
                    mob.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert_eq!(
                    game.as_player(lp, conn, |g, lp| {
                        mob.set_target(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g, lp },
                            Some(target),
                        )
                    }),
                    Some(false)
                );
                assert_eq!(
                    mob.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert!(
                    sunrise_gameplay_common::game::resident_memory::resolve_entity_key(
                        &lp.common.lv.store,
                        5000,
                    )
                    .and_then(|key| lp.common.lv.bodies.living(key))
                    .and_then(|cold| cold.selected)
                    .is_none()
                );
            });
        });
    }
    /// `as_player_at` starts a turn only for the guest it names: another `conn` at that place,
    /// a place past the list's end, and a guest already in a turn are refused, not a panic.
    #[test]
    #[ignore = "daily"]
    fn a_turn_at_a_place_is_refused_for_another_guest() {
        use sunrise_gameplay_common::game::lan_actions::TurnRefused;
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let (_, fake_conn, real_conn) = fake(game, lp, None, 0);
                let gi = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guests
                    .iter()
                    .position(|g| g.conn == fake_conn)
                    .unwrap();
                assert_eq!(
                    game.as_player_at(lp, gi, real_conn, |_, _lp| ()),
                    Err(TurnRefused::Gone)
                );
                assert_eq!(
                    game.as_player_at(lp, 999, fake_conn, |_, _lp| ()),
                    Err(TurnRefused::Gone)
                );
                let nested = game.as_player_at(lp, gi, fake_conn, |g, lp| {
                    g.as_player_at(lp, gi, fake_conn, |_, _lp| ())
                });
                assert_eq!(nested, Ok(Err(TurnRefused::Nested)));
                assert_eq!(game.as_player_at(lp, gi, fake_conn, |_, _lp| 7), Ok(7));
            });
        });
    }
    /// 1, 64 and 256 fakes each clicking the stone floor with an empty hand every tick, the full
    /// admission and use path (vanilla passes). Run with `-- --ignored --nocapture`, in release.
    #[test]
    #[ignore = "timing"]
    fn fakes_acting_each_tick_cost() {
        #[derive(Clone, Copy, Debug)]
        enum Kind {
            UseOn,
            Attack,
            BreakBlock,
        }
        for kind in [Kind::UseOn, Kind::Attack, Kind::BreakBlock] {
            for count in [1u128, 64, 256] {
                sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
                    game.with_turn(|game, lp| {
                        let (first, ..) = fake(game, lp, None, 0);
                        let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                        let mut players = vec![first];
                        for i in 1..count {
                            players.push(
                                game.fake_player(lp, level, 100 + i, &format!("fake{i}"))
                                    .unwrap(),
                            );
                        }
                        let keys: Vec<_> = game
                            .server
                            .lan
                            .as_ref()
                            .unwrap()
                            .hub
                            .guests
                            .iter()
                            .map(|g| g.player)
                            .collect();
                        for key in keys {
                            let mut body = game.server.players.get_mut(key).unwrap().body_parts();
                            body.body.set_position([0.5, 64.0, 0.5]);
                            *body.yaw = -90.0;
                        }
                        let target = zombie(game, lp, 5000, [2.0, 64.0, 0.5]);
                        let zombie_key = entity_key(lp, 5000).unwrap();
                        let stone = game
                            .pack
                            .assets
                            .registry
                            .default_state("minecraft:stone")
                            .unwrap();
                        let (action, expected) = match kind {
                            Kind::UseOn => (on_top([1, 63, 0]), ActionOutcome::Passed),
                            Kind::Attack => {
                                (PlayerAction::Attack { target }, ActionOutcome::Consumed)
                            }
                            Kind::BreakBlock => (
                                PlayerAction::BreakBlock { pos: [1, 63, 0] },
                                ActionOutcome::Consumed,
                            ),
                        };
                        let ticks = 200;
                        let start = std::time::Instant::now();
                        for _ in 0..ticks {
                            // The zombie never dies, and each break has a stone to break.
                            game.with_mob_synced(lp, zombie_key, |w| w.set_health(20.0))
                                .unwrap();
                            for &player in &players {
                                if let Kind::BreakBlock = kind {
                                    lp.common.lv.world.set(1, 63, 0, stone).unwrap();
                                }
                                let outcome = game.player_perform_action(lp, player, action);
                                assert_eq!(outcome, Ok(expected));
                            }
                        }
                        let elapsed = start.elapsed();
                        let per_tick = elapsed / ticks;
                        let per_action = elapsed / (ticks * players.len() as u32);
                        eprintln!(
                            "fake_action kind={kind:?} players={count} ns_per_action={}",
                            per_action.as_nanos()
                        );
                        println!(
                            "{kind:?}, {count} fakes: {per_tick:?} a tick, {per_action:?} an action"
                        );
                    });
                });
            }
        }
    }
    #[test]
    #[ignore = "daily"]
    fn a_real_player_is_unaffected_at_every_effect_site() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let (_, _, real_conn) = fake(game, lp, None, 0);
                for effect in [
                    FakeEffect::Menu,
                    FakeEffect::Sleep,
                    FakeEffect::Ride,
                    FakeEffect::ChangeDimension,
                ] {
                    assert_eq!(
                        game.as_player(lp, real_conn, |g, lp| g.fake_blocks(lp, effect)),
                        Some(false)
                    );
                }
                // A real guest's click on a chest is the vanilla click, nothing stopped.
                place(game, lp, [1, 64, 0], "minecraft:chest");
                let gi = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guests
                    .iter()
                    .position(|g| g.conn == real_conn)
                    .unwrap();
                let hit = sunrise_gameplay_common::game::Hit {
                    pos: [1, 64, 0],
                    face: [0, 1, 0],
                    point: [1.5, 65.0, 0.5],
                    inside: false,
                };
                assert_eq!(
                    game.guest_use_item_on(lp, real_conn, gi, hit, Hand::Main, None),
                    Ok(true)
                );
                assert_eq!(
                    game.as_player(lp, real_conn, |g, lp| g.native_may_board(lp, 99)),
                    Some(true)
                );
            });
        });
    }
}

#[cfg(test)]
pub(crate) mod player_rule_tests {
    use sunrise_core::position::BlockPos;
    use sunrise_gameplay::game::native_guest_turn_tests::with_guests;
    use {
        crate::game::native_server::*,
        sunrise_gameplay_common::game::native_server::{
            GlobalPos, Identifier, PlayerRespawnConfig,
        },
    };

    /// The guests of `with_guests` are rows 0 and 1; both stand in the level in place.
    fn in_this_level(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ) {
        let level = lp.common.lv.dim().id().to_owned();
        game.server
            .lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update_all(|g| {
                g.dimension = level.clone();
            });
    }

    fn at(dimension: &str, [x, y, z]: [i32; 3]) -> GlobalPos {
        GlobalPos::new(
            Identifier::parse(dimension).unwrap(),
            BlockPos::new(x, y, z),
        )
    }

    fn respawn(dimension: &str, pos: [i32; 3], yaw: f32, forced: bool) -> PlayerRespawnConfig {
        PlayerRespawnConfig {
            position: at(dimension, pos),
            yaw,
            forced,
        }
    }

    /// `/spawnpoint`'s write and `getRespawnConfig`'s read, on each player's own record.
    #[test]
    #[ignore = "daily"]
    fn a_respawn_point_is_read_and_written_in_the_players_own_record() {
        with_guests(|game| {
            game.with_turn(|game, lp| {
                let (a, b) = (game.player(lp, 12).unwrap(), game.player(lp, 13).unwrap());
                assert_eq!(
                    a.respawn_config(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(None),
                    "none until set"
                );

                // The yaw wraps as `RespawnData.of` does: 270 degrees is -90.
                let nether = "minecraft:the_nether";
                assert!(a.set_respawn_config(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(respawn(nether, [1, 2, 3], 270.0, true))
                ));
                assert_eq!(
                    a.respawn_config(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(Some(respawn(nether, [1, 2, 3], -90.0, true)))
                );
                let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
                assert_eq!(
                    game.server.players.get(key).unwrap().server.respawn.saved,
                    Some((nether.into(), [1, 2, 3], -90.0, 0.0, true)),
                    "the record a respawn reads"
                );
                assert_eq!(
                    b.respawn_config(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(None),
                    "the other is untouched"
                );

                // The acting player reads the point in their own record.
                let seen = game
                    .as_player(lp, 12, |game, lp| {
                        a.respawn_config(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: &*game,
                            lp: &*lp,
                        })
                    })
                    .unwrap();
                assert_eq!(seen, Some(Some(respawn(nether, [1, 2, 3], -90.0, true))));

                // Refused writes change nothing: a dimension the game does not have, a yaw that is not a number.
                let nowhere = respawn("test:nowhere", [9, 9, 9], 0.0, false);
                assert!(!a.set_respawn_config(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(nowhere)
                ));
                let not_a_number = respawn(nether, [9, 9, 9], f32::NAN, false);
                assert!(!a.set_respawn_config(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(not_a_number)
                ));
                assert_eq!(
                    a.respawn_config(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(Some(respawn(nether, [1, 2, 3], -90.0, true)))
                );

                // None forgets it.
                assert!(a.set_respawn_config(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    None
                ));
                assert_eq!(
                    a.respawn_config(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(None)
                );
                let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
                assert_eq!(
                    game.server.players.get(key).unwrap().server.respawn.saved,
                    None
                );
            });
        });
    }

    /// The write goes through `spawn_point_change`, so a mod's `player_set_spawn` veto refuses it, as it does `/spawnpoint`.
    #[test]
    #[ignore = "daily"]
    fn a_mods_veto_refuses_the_respawn_write() {
        struct Veto;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Veto {
            fn player_set_spawn(
                &self,
                _: &mut dyn mod_api::ServerHost,
                _: &mut mod_api::PlayerSetSpawnEvent,
            ) -> mod_api::Flow {
                mod_api::Flow::Cancel
            }
        }
        let mods = vec![mod_api::ModEntry::new("veto", Box::new(Veto))].into();
        mod_platform::testing::with_mods(mods, || {
            with_guests(|game| {
                game.with_turn(|game, lp| {
                    let a = game.player(lp, 12).unwrap();
                    let overworld = "minecraft:overworld";
                    let config = respawn(overworld, [1, 2, 3], 0.0, false);
                    assert!(!a.set_respawn_config(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Some(config)
                    ));
                    assert_eq!(
                        a.respawn_config(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: &*game,
                            lp: &*lp
                        }),
                        Some(None)
                    );
                });
            });
        });
    }

    /// The client's text-filtering option, as its `ClientInformation` said.
    #[test]
    #[ignore = "daily"]
    fn text_filtering_is_what_the_clients_information_said() {
        with_guests(|game| {
            game.with_turn(|game, lp| {
                let (a, b) = (game.player(lp, 12).unwrap(), game.player(lp, 13).unwrap());
                game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                    g.info.text_filtering = true;
                });
                assert_eq!(
                    a.text_filtering(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(true)
                );
                assert_eq!(
                    b.text_filtering(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(false)
                );
                // A later `ClientInformation` replaces it.
                game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                    g.info.text_filtering = false;
                });
                assert_eq!(
                    a.text_filtering(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(false)
                );
            });
        });
    }

    /// The client's language, as its `ClientInformation` said, with `en_us` for a connectionless
    /// acting player and `None` for a stale or unavailable player.
    #[test]
    #[ignore = "daily"]
    fn language_is_what_the_clients_information_said() {
        with_guests(|game| {
            game.with_turn(|game, lp| {
                let (a, b) = (game.player(lp, 12).unwrap(), game.player(lp, 13).unwrap());
                // Default `ClientInformation` language before any custom update.
                assert_eq!(
                    a.language(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some("en_us")
                );
                assert_eq!(
                    b.language(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some("en_us")
                );

                game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                    g.info.language = "ja_jp".into();
                });
                assert_eq!(
                    a.language(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some("ja_jp")
                );
                assert_eq!(
                    b.language(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some("en_us")
                );

                // A later `ClientInformation` replaces it.
                game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                    g.info.language = "de_de".into();
                });
                assert_eq!(
                    a.language(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some("de_de")
                );

                // A stale handle (wrong epoch or unknown identity) returns `None`.
                let stale_epoch = mod_api::__private::game::player_ref(
                    mod_api::WorldEpoch::new(a.epoch().get().wrapping_add(1)),
                    mod_api::PlayerRecord::new(12).unwrap(),
                    a.uuid(),
                );
                let unknown_id = mod_api::__private::game::player_ref(
                    a.epoch(),
                    mod_api::PlayerRecord::new(u64::from(u32::MAX)).unwrap(),
                    999,
                );
                assert_eq!(
                    stale_epoch.language(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    None
                );
                assert_eq!(
                    unknown_id.language(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    None
                );

                // An acting player with no connection falls back to `ClientInformation`'s default `en_us`,
                // while a disconnected guest returns `None`.
                game.server.lan = None;
                assert_eq!(
                    a.language(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    None
                );
                game.server.players.forged_actor().uuid = Some(99);
                game.server.players.forged_actor().entity = Some(20);
                game.server.players.forged_actor().name = Some("Acting".into());
                lp.pl.permission = 0;
                let acting = game.native_acting_player(lp).unwrap();
                assert_eq!(
                    acting.language(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some("en_us")
                );
            });
        });
    }

    /// The sleep reads and the counter write, with the night skip's own counts as the oracle.
    #[test]
    #[ignore = "daily"]
    fn sleep_eligibility_and_the_timer_follow_the_players_state() {
        with_guests(|game| {
            game.with_turn(|game, lp| {
                in_this_level(game, lp);
                let (a, b) = (game.player(lp, 12).unwrap(), game.player(lp, 13).unwrap());
                let (active, sleeping, deep) = game.sleep_counts(lp);
                assert_eq!(
                    a.sleep_timer(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(0)
                );
                assert_eq!(
                    a.counts_for_sleep(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(true)
                );
                assert_eq!(
                    a.sleep_ignored(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(false)
                );

                // A player in bed at 100 ticks is one of the deep sleepers the night waits for.
                let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
                game.server.players.get_mut(key).unwrap().common.sleeping = Some([5, 64, 5]);
                assert!(a.set_sleep_timer(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    100
                ));
                assert_eq!(
                    a.sleep_timer(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(100)
                );
                assert_eq!(
                    game.server.players.get(key).unwrap().common.sleep_timer,
                    100
                );
                assert_eq!(game.sleep_counts(lp), (active, sleeping + 1, deep + 1));
                assert!(a.set_sleep_timer(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    -1
                ));
                assert_eq!(
                    a.sleep_timer(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(-1)
                );
                assert_eq!(game.sleep_counts(lp), (active, sleeping + 1, deep));
                assert!(a.set_sleep_timer(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    110
                ));
                assert_eq!(
                    a.sleep_timer(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(110)
                );

                // Ignoring leaves an out-of-bed player out of the count, and an in-bed one in.
                assert!(b.set_sleep_ignored(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));
                assert_eq!(
                    b.sleep_ignored(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(true)
                );
                assert_eq!(
                    b.counts_for_sleep(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(false)
                );
                assert_eq!(game.sleep_counts(lp).0, active - 1);
                assert!(a.set_sleep_ignored(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));
                assert_eq!(
                    a.counts_for_sleep(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(true),
                    "in bed"
                );
                game.server.players.get_mut(key).unwrap().common.sleeping = None;
                assert_eq!(
                    a.counts_for_sleep(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(false),
                    "out of bed"
                );
                assert!(a.set_sleep_ignored(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    false
                ));
                assert!(b.set_sleep_ignored(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    false
                ));
                assert_eq!(
                    a.counts_for_sleep(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(true)
                );

                // A spectator is never counted.
                let spectator_key = game.server.lan.as_ref().unwrap().hub.guests[1].player;
                game.server
                    .players
                    .get_mut(spectator_key)
                    .unwrap()
                    .mode_parts()
                    .set_mode(sunrise_core::game_mode::GameMode::Spectator);
                assert_eq!(
                    b.counts_for_sleep(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(false)
                );

                // The acting player's state is the one in place.
                let seen = game
                    .as_player(lp, 12, |game, lp| {
                        (
                            a.sleep_timer(&sunrise_gameplay::game::server_side::ServerAtRef {
                                g: &*game,
                                lp: &*lp,
                            }),
                            a.counts_for_sleep(&sunrise_gameplay::game::server_side::ServerAtRef {
                                g: &*game,
                                lp: &*lp,
                            }),
                        )
                    })
                    .unwrap();
                assert_eq!(seen, (Some(110), Some(true)));
            });
        });
    }
}
use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;
