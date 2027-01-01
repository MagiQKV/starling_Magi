#![cfg(test)]
use sunrise_core::geometry::Vec3;
use sunrise_level::containers::BlockEntity;
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sunrise_core::random::RandomSource;
    use sunrise_sim::mobs::spawner::Spawner;

    /// Keeps the spawner block at `self.0` going with no player near, and the one at `self.1`
    /// idle with one beside it; logs what it is asked.
    struct Rule(
        [i32; 3],
        [i32; 3],
        std::sync::Arc<std::sync::Mutex<Vec<(String, [i32; 3], bool)>>>,
    );
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Rule {
        fn spawner_active(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::SpawnerActiveEvent<'_>,
        ) {
            let mod_api::Spawner::Block { pos } = event.spawner else {
                return;
            };
            let pos = [pos.x, pos.y, pos.z];
            self.2
                .lock()
                .unwrap()
                .push((event.dimension.to_owned(), pos, event.active));
            if pos == self.0 {
                event.active = true;
            } else if pos == self.1 {
                event.active = false;
            }
        }
    }

    /// `spawner_active` (#6040): a mod keeps a spawner with no player in range ticking and one
    /// with a player beside it idle, each asked once a tick from vanilla's `isNearPlayer`
    /// answer, and the saved `RequiredPlayerRange` is left as it was. At delay 0 the forced-active
    /// far spawner runs its spawn (`BaseSpawner.serverTick` reads the answer the tick settled on,
    /// not `isNearPlayer` again) and the hook is not asked a second time.
    #[test]
    #[ignore = "daily"]
    fn a_mod_decides_whether_a_spawner_is_active() {
        let heard = std::sync::Arc::default();
        let (far, near) = ((8, 64, 120), (8, 64, 12));
        let mods = vec![mod_api::ModEntry::new(
            "rule",
            Box::new(Rule(
                [8, 64, 120],
                [8, 64, 12],
                std::sync::Arc::clone(&heard),
            )),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    game.options.dedicated = Some(Vec::new());
                    game.hold_console_body(
                        lp,
                        Box::new(sunrise_sim::motion::PlayerMotion::new(
                            game.motion,
                            Vec3::new(8.5, 64.0, 8.5),
                        )),
                    );
                    for key in [far, near] {
                        let spawner = Spawner {
                            spawn_delay: 3,
                            ..Spawner::default()
                        };
                        lp.common
                            .lv
                            .world
                            .block_entities
                            .insert(key, BlockEntity::Spawner(Box::new(spawner)));
                    }
                    let state = |lp: &sunrise_gameplay::game::server_side::ServerTurn, key| match lp
                        .common
                        .lv
                        .world
                        .block_entities
                        .get(&key)
                    {
                        Some(BlockEntity::Spawner(s)) => (s.spawn_delay, s.required_player_range),
                        _ => panic!("the spawner is gone"),
                    };
                    game.tick_spawner(lp, far).unwrap();
                    game.tick_spawner(lp, near).unwrap();
                    assert_eq!(
                        state(lp, far),
                        (2, 16),
                        "no player near, but the mod keeps it going"
                    );
                    assert_eq!(
                        state(lp, near),
                        (3, 16),
                        "a player beside it, but the mod idles it"
                    );
                    let dimension = lp.common.lv.dim().id().to_owned();
                    assert_eq!(
                        *heard.lock().unwrap(),
                        [
                            (dimension.clone(), [8, 64, 120], false),
                            (dimension.clone(), [8, 64, 12], true)
                        ]
                    );
                    // At delay 0 the far spawner the mod forces active runs its spawn, which
                    // with nothing to spawn draws its next delay: the spawn reads the tick's
                    // answer, since asking the level again would find no player and stop it.
                    lp.common.lv.world.chunks.insert(
                        (0, 7),
                        std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 7)),
                    );
                    heard.lock().unwrap().clear();
                    lp.common.lv.world.block_entities.insert(
                        far,
                        BlockEntity::Spawner(Box::new(Spawner {
                            spawn_delay: 0,
                            ..Spawner::default()
                        })),
                    );
                    game.tick_spawner(lp, far).unwrap();
                    let (delay, range) = state(lp, far);
                    assert!((200..800).contains(&delay), "{delay}");
                    assert_eq!(range, 16);
                    assert_eq!(
                        *heard.lock().unwrap(),
                        [(dimension, [8, 64, 120], false)],
                        "asked once for the tick, not again by the spawn"
                    );
                });
            });
        });
    }

    /// Where the spawners of the entity tests below stand.
    const AT: (i32, i32, i32) = (8, 64, 8);

    /// A game from the prepared resources with the nine empty columns around `AT` resident and
    /// the player 13 blocks above it: in the spawner's 16-block range.
    fn with_spawner_game(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
        let root = crate::prepared_test_root::prepared_root(&[]);
        sunrise_gameplay::game::native_entity_refs::tests::with_game_at(root, |game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                for cx in -1..=1 {
                    for cz in -1..=1 {
                        lp.common.lv.world.chunks.insert(
                            (cx, cz),
                            std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(cx, cz)),
                        );
                    }
                }
                game.hold_console_body(
                    lp,
                    Box::new(sunrise_sim::motion::PlayerMotion::new(
                        game.motion,
                        Vec3::new(8.5, 77.0, 8.5),
                    )),
                );
            });
            test(game);
        });
    }

    /// The delay the entity tests' spawners draw: `MinSpawnDelay` and `MaxSpawnDelay` both, so
    /// `BaseSpawner.delay` takes it without a draw and a test can tell it from the 0 it started at.
    const DELAY: i32 = 321;

    /// One server tick of a spawner at `AT` loaded from `snbt` (its saved block entity); the
    /// spawner's delay after it.
    fn tick_spawner_from(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        snbt: &str,
    ) -> i32 {
        use sunrise_sim::mobs::spawner::SpawnerExt as _;
        let (tag, _) = sunrise_core::nbt::parse_snbt(snbt).expect("snbt");
        lp.common
            .lv
            .world
            .block_entities
            .insert(AT, BlockEntity::Spawner(Box::new(Spawner::load(&tag))));
        game.tick_spawner(lp, AT).unwrap();
        match lp.common.lv.world.block_entities.get(&AT) {
            Some(BlockEntity::Spawner(s)) => s.spawn_delay,
            _ => panic!("the spawner is gone"),
        }
    }

    /// `BaseSpawner.serverTick` (#6599) creates an armor stand, which is no mob: each attempt
    /// adds one before the next, so with `MaxNearbyEntities` 2 the third of four attempts finds
    /// two stands near and draws the next delay.
    #[test]
    #[ignore = "daily"]
    fn a_spawner_adds_armor_stands_up_to_its_nearby_limit() {
        with_spawner_game(|game| {
            game.with_turn(|game, lp| {
                let delay = tick_spawner_from(
                    game,
                    lp,
                    "{Delay:0,MinSpawnDelay:321,MaxSpawnDelay:321,SpawnCount:4,MaxNearbyEntities:2,\
                 SpawnData:{entity:{id:\"minecraft:armor_stand\"}}}",
                );
                assert_eq!(lp.common.lv.bodies.armor_stands.iter().len(), 2);
                assert_eq!(lp.common.lv.bodies.mobs.iter().len(), 0);
                assert_eq!(delay, DELAY);
            });
        });
    }

    /// A boat and a minecart spawn from a spawner (#6599). The nearby count is by exact class,
    /// and every wooden boat is a `Boat`: a birch boat spawner with `MaxNearbyEntities` 1 beside
    /// the oak boat adds none.
    #[test]
    #[ignore = "daily"]
    fn a_spawner_adds_boats_and_minecarts_and_counts_wooden_boats_as_one_class() {
        with_spawner_game(|game| {
            game.with_turn(|game, lp| {
                tick_spawner_from(
                    game,
                    lp,
                    "{Delay:0,SpawnCount:1,SpawnData:{entity:{id:\"minecraft:oak_boat\"}}}",
                );
                assert_eq!(lp.common.lv.bodies.boats.iter().len(), 1);
                tick_spawner_from(
                    game,
                    lp,
                    "{Delay:0,SpawnCount:1,MaxNearbyEntities:1,\
                 SpawnData:{entity:{id:\"minecraft:birch_boat\"}}}",
                );
                assert_eq!(
                    lp.common.lv.bodies.boats.iter().len(),
                    1,
                    "the oak boat counts for the birch boat spawner"
                );
                tick_spawner_from(
                    game,
                    lp, // Up to four attempts, as one may meet the boat's collision box.
                    "{Delay:0,SpawnCount:4,MaxNearbyEntities:1,\
                 SpawnData:{entity:{id:\"minecraft:minecart\"}}}",
                );
                assert_eq!(lp.common.lv.bodies.carts.iter().len(), 1);
            });
        });
    }

    /// Primed TNT spawns from a spawner with the fuse its data gives (#6599).
    #[test]
    #[ignore = "daily"]
    fn a_spawner_adds_primed_tnt() {
        with_spawner_game(|game| {
            game.with_turn(|game, lp| {
                let delay = tick_spawner_from(
                    game,
                    lp,
                    "{Delay:0,MinSpawnDelay:321,MaxSpawnDelay:321,SpawnCount:1,\
                 SpawnData:{entity:{id:\"minecraft:tnt\",fuse:40s}}}",
                );
                assert_eq!(lp.common.lv.bodies.tnts.iter().len(), 1);
                assert_eq!(lp.common.lv.bodies.tnts.iter().next().unwrap().1.fuse, 40);
                assert_eq!(delay, DELAY);
            });
        });
    }

    /// The nearby count reads every live entity of the spawned class, those outside the main
    /// entity lists too (#6599): an item frame beside an item frame spawner counts against its
    /// `MaxNearbyEntities`. With a limit of 1 it adds none; with 2, the first attempt adds one
    /// and the second finds two.
    #[test]
    #[ignore = "daily"]
    fn a_spawner_counts_the_item_frames_beside_it() {
        with_spawner_game(|game| {
            game.with_turn(|game, lp| {
                game.summon_with_nbt(lp, "minecraft:item_frame", [9.5, 64.5, 8.5], "{Facing:3b}")
                    .unwrap()
                    .expect("the frame beside the spawner");
                tick_spawner_from(
                    game,
                    lp,
                    "{Delay:0,SpawnCount:4,MaxNearbyEntities:1,\
                 SpawnData:{entity:{id:\"minecraft:item_frame\"}}}",
                );
                assert_eq!(
                    lp.common.lv.bodies.item_frames.iter().len(),
                    1,
                    "the frame beside it counts"
                );
                tick_spawner_from(
                    game,
                    lp,
                    "{Delay:0,SpawnCount:4,MaxNearbyEntities:2,\
                 SpawnData:{entity:{id:\"minecraft:item_frame\"}}}",
                );
                assert_eq!(lp.common.lv.bodies.item_frames.iter().len(), 2);
            });
        });
    }

    /// Each attempt's entity and its passengers join before the next attempt reads the level
    /// (#6599): an armor stand carrying a pig whose data fixes its UUID adds both, and the second
    /// attempt's `tryAddFreshEntityWithPassengers` finds that pig's UUID loaded and delays. (A
    /// stand cannot carry a stand here: the shared loader keeps a passenger only when it is a mob,
    /// a general type or a lightning bolt, as `/summon` does: #7307.)
    #[test]
    #[ignore = "daily"]
    fn a_spawner_sees_the_passengers_it_added() {
        with_spawner_game(|game| {
            game.with_turn(|game, lp| {
                let delay = tick_spawner_from(
                    game,
                    lp,
                    "{Delay:0,MinSpawnDelay:321,MaxSpawnDelay:321,SpawnCount:4,MaxNearbyEntities:6,\
                 SpawnData:{entity:{id:\"minecraft:armor_stand\",\
                 Passengers:[{id:\"minecraft:pig\",UUID:[I;1,2,3,4]}]}}}",
                );
                assert_eq!(lp.common.lv.bodies.armor_stands.iter().len(), 1);
                let pigs = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .iter()
                    .filter(|(_, m)| m.kind.id == "minecraft:pig")
                    .count();
                assert_eq!(pigs, 1);
                assert_eq!(delay, DELAY);
            });
        });
    }

    /// Keeps every armor stand out of the level when `cancel` is set; counts the joins it was
    /// asked about, the `entities_load` notifications and the lightning strikes by cause, and
    /// logs the stands' joins and the `entity_place` game events in the order they come.
    #[derive(Default)]
    struct Gate {
        joins: std::sync::atomic::AtomicUsize,
        cancel: std::sync::atomic::AtomicBool,
        loads: std::sync::atomic::AtomicUsize,
        strikes: std::sync::Mutex<Vec<String>>,
        order: std::sync::Mutex<Vec<(&'static str, Option<u32>)>>,
    }
    struct GateMod(std::sync::Arc<Gate>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for GateMod {
        fn entity_join_level(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityJoinLevelEvent<'_>,
        ) -> mod_api::Flow {
            use std::sync::atomic::Ordering;
            if event.kind != "minecraft:armor_stand" {
                return mod_api::Flow::Continue;
            }
            self.0.joins.fetch_add(1, Ordering::SeqCst);
            self.0
                .order
                .lock()
                .unwrap()
                .push(("join", Some(event.subject.id().get())));
            if self.0.cancel.load(Ordering::SeqCst) {
                mod_api::Flow::Cancel
            } else {
                mod_api::Flow::Continue
            }
        }
        fn entities_load(
            &self,
            _: &mut dyn mod_api::ServerHost,
            _: &mut mod_api::EntitiesLoadEvent<'_>,
        ) {
            self.0
                .loads
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        fn lightning_strike(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::LightningStrikeEvent<'_>,
        ) -> mod_api::Flow {
            self.0.strikes.lock().unwrap().push(event.cause.to_owned());
            mod_api::Flow::Continue
        }
        fn vanilla_game_event(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::VanillaGameEventEvent<'_>,
        ) -> mod_api::Flow {
            if event.event == "minecraft:entity_place" {
                self.0.order.lock().unwrap().push(("place", event.cause));
            }
            mod_api::Flow::Continue
        }
    }
    fn with_gate(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>, &Gate)) {
        let gate = std::sync::Arc::new(Gate::default());
        let mods = vec![mod_api::ModEntry::new(
            "gate",
            Box::new(GateMod(std::sync::Arc::clone(&gate))),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || with_spawner_game(|game| test(game, &gate)));
    }

    /// A join a mod cancels after the UUID check (#6599): the attempt still counts as a spawn,
    /// as vanilla's `tryAddFreshEntityWithPassengers` is true, so the tick ends with a new
    /// delay; but the stand kept out is not near for the next attempt, which is asked about too.
    #[test]
    #[ignore = "daily"]
    fn a_canceled_join_counts_as_a_spawn_but_not_as_a_nearby_entity() {
        with_gate(|game, gate| {
            game.with_turn(|game, lp| {
                use std::sync::atomic::Ordering;
                gate.cancel.store(true, Ordering::SeqCst);
                let joins = gate.joins.load(Ordering::SeqCst);
                let delay = tick_spawner_from(
                    game,
                    lp,
                    "{Delay:0,MinSpawnDelay:321,MaxSpawnDelay:321,SpawnCount:2,MaxNearbyEntities:1,\
                 SpawnData:{entity:{id:\"minecraft:armor_stand\"}}}",
                );
                assert_eq!(lp.common.lv.bodies.armor_stands.iter().len(), 0);
                assert_eq!(
                    gate.joins.load(Ordering::SeqCst) - joins,
                    2,
                    "both attempts spawn"
                );
                // Each kept-out stand's ENTITY_PLACE still goes out, before the next attempt joins.
                let order: Vec<&str> = gate.order.lock().unwrap().iter().map(|e| e.0).collect();
                assert_eq!(order, ["join", "place", "join", "place"]);
                assert_eq!(delay, DELAY);
            });
        });
    }

    /// Each attempt's effects go out before the next attempt (#6599), as in vanilla's
    /// `serverTick`: the first stand joins, then its `gameEvent(ENTITY_PLACE)` with that stand as
    /// its source, then the second stand's join and event.
    #[test]
    #[ignore = "daily"]
    fn each_spawned_entity_places_itself_before_the_next_attempt() {
        with_gate(|game, gate| {
            game.with_turn(|game, lp| {
                tick_spawner_from(
                    game,
                    lp,
                    "{Delay:0,SpawnCount:2,MaxNearbyEntities:6,\
                 SpawnData:{entity:{id:\"minecraft:armor_stand\"}}}",
                );
                assert_eq!(lp.common.lv.bodies.armor_stands.iter().len(), 2);
                let order = gate.order.lock().unwrap().clone();
                let [
                    ("join", Some(a)),
                    ("place", Some(pa)),
                    ("join", Some(b)),
                    ("place", Some(pb)),
                ] = order[..]
                else {
                    panic!("{order:?}");
                };
                assert_ne!(a, b);
                assert_eq!((pa, pb), (a, b), "each event's source is its own stand");
            });
        });
    }

    /// A spawner's entity is a fresh spawn (#6599): it joins, but no `entities_load` tells of a
    /// saved record read, and a lightning bolt it makes is no command's strike.
    #[test]
    #[ignore = "daily"]
    fn a_spawner_spawn_is_no_loaded_record_or_command_strike() {
        with_gate(|game, gate| {
            game.with_turn(|game, lp| {
                use std::sync::atomic::Ordering;
                let (joins, loads) = (
                    gate.joins.load(Ordering::SeqCst),
                    gate.loads.load(Ordering::SeqCst),
                );
                tick_spawner_from(
                    game,
                    lp,
                    "{Delay:0,SpawnCount:1,SpawnData:{entity:{id:\"minecraft:armor_stand\"}}}",
                );
                assert_eq!(lp.common.lv.bodies.armor_stands.iter().len(), 1);
                assert_eq!(gate.joins.load(Ordering::SeqCst) - joins, 1);
                tick_spawner_from(
                    game,
                    lp,
                    "{Delay:0,SpawnCount:1,SpawnData:{entity:{id:\"minecraft:lightning_bolt\"}}}",
                );
                assert_eq!(lp.common.lv.bodies.bolts.iter().len(), 1);
                assert_eq!(gate.loads.load(Ordering::SeqCst), loads);
                assert!(
                    gate.strikes.lock().unwrap().is_empty(),
                    "{:?}",
                    gate.strikes.lock().unwrap()
                );
            });
        });
    }

    /// `BaseSpawner.serverTick` with a player in range: a running delay only
    /// goes down by one a tick, drawing nothing from the level random and
    /// adding no mob. At 0 the spawn runs: with nothing to spawn it calls
    /// `delay`, which draws the next delay in [MinSpawnDelay, MaxSpawnDelay).
    #[test]
    #[ignore = "daily"]
    fn a_running_delay_counts_down_without_drawing() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
                game.hold_console_body(
                    lp,
                    Box::new(sunrise_sim::motion::PlayerMotion::new(
                        game.motion,
                        Vec3::new(8.5, 64.0, 8.5),
                    )),
                );
                let key = (8, 64, 12);
                let spawner = Spawner {
                    spawn_delay: 3,
                    ..Spawner::default()
                };
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert(key, BlockEntity::Spawner(Box::new(spawner)));
                let delay = |lp: &sunrise_gameplay::game::server_side::ServerTurn| match lp
                    .common
                    .lv
                    .world
                    .block_entities
                    .get(&key)
                {
                    Some(BlockEntity::Spawner(s)) => s.spawn_delay,
                    _ => panic!("the spawner is gone"),
                };
                for expected in [2, 1, 0] {
                    let mut before = lp.common.lv.world.random.get().clone();
                    game.tick_spawner(lp, key).unwrap();
                    assert_eq!(delay(lp), expected);
                    assert_eq!(
                        lp.common.lv.world.random.get_mut().next_long(),
                        before.next_long(),
                        "no draw at delay {expected}"
                    );
                    assert_eq!(lp.common.lv.bodies.mobs.iter().len(), 0);
                }
                let mut before = lp.common.lv.world.random.get().clone();
                game.tick_spawner(lp, key).unwrap();
                assert!((200..800).contains(&delay(lp)), "{}", delay(lp));
                assert_ne!(
                    lp.common.lv.world.random.get_mut().next_long(),
                    before.next_long()
                );
            });
        });
    }

    /// A trial tracks an armor stand by UUID until the stand dies or is removed.
    #[test]
    #[ignore = "daily"]
    fn a_trial_spawner_adds_and_tracks_an_armor_stand() {
        use sunrise_core::java_hash_set::JavaUuid;
        use sunrise_sim::mobs::trial_spawner::{TrialSpawner, TrialSpawnerExt as _, TrialState};
        with_spawner_game(|game| {
            let (tag, _) = sunrise_core::nbt::parse_snbt(
                "{spawn_data:{entity:{id:\"minecraft:armor_stand\"}}}",
            )
            .expect("snbt");
            let mut spawner = TrialSpawner::load(&tag, None);
            game.with_turn(|game, lp| {
                game.server_tick_trial_spawner(lp, AT, &mut spawner, TrialState::Active, false)
                    .unwrap();
                assert_eq!(
                    lp.common.lv.bodies.armor_stands.iter().len(),
                    1,
                    "the trial spawns a stand"
                );
                assert_eq!(lp.common.lv.bodies.mobs.iter().len(), 0);
                let (key, _) = lp.common.lv.bodies.armor_stands.iter().next().unwrap();
                let uuid = lp.common.lv.store.base(key).unwrap().uuid;
                assert_eq!(
                    spawner.current_mobs.iter().copied().collect::<Vec<_>>(),
                    [JavaUuid(uuid)],
                    "and tracks it by UUID"
                );
                assert_eq!(spawner.total_mobs_spawned, 1);

                game.level_data.game_time += 1;
                game.server_tick_trial_spawner(lp, AT, &mut spawner, TrialState::Active, false)
                    .unwrap();
                assert_eq!(
                    spawner.current_mobs.len(),
                    1,
                    "still tracked while it stays"
                );
                assert_eq!(lp.common.lv.bodies.armor_stands.iter().len(), 1);

                // A dead armor stand whose row is still present is untracked (`LivingEntity.isAlive`).
                lp.common
                    .lv
                    .bodies
                    .armor_stands
                    .get_mut(key)
                    .unwrap()
                    .health = 0.0;
                game.level_data.game_time += 1;
                game.server_tick_trial_spawner(lp, AT, &mut spawner, TrialState::Active, false)
                    .unwrap();
                assert!(
                    spawner.current_mobs.is_empty(),
                    "a dead stand leaves the trial even while its row stays"
                );
            });
        });
    }
}
