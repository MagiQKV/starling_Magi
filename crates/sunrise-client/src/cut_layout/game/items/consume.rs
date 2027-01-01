#![cfg(any(test, feature = "parity-fixtures"))]
use sunrise_core::geometry::Vec3;
use sunrise_items::items::ItemStack;
use sunrise_world::teleport_consume::TeleportConsume;
#[cfg(any(test, feature = "parity-fixtures"))]
pub(crate) mod teleport_hook_tests {
    use sunrise_core::random::RandomSource;
    use sunrise_gameplay::game::server_side::consume::teleport_hook_tests::ConsumptionProbe;
    use sunrise_gameplay_common::game::tables::GameItems;

    use sunrise_gameplay_common::game::api_values::test_snapshot;

    use super::*;

    use mod_api::ModEntry;

    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    use sunrise_sim::motion::PlayerMotion;

    #[test]
    #[ignore = "daily"]
    fn consumption_hook_keeps_the_stack_before_use_and_cancellation_stops_attempts() {
        run_consumption_hook_keeps_the_stack_before_use_and_cancellation_stops_attempts();
    }
    pub(crate) fn run_consumption_hook_keeps_the_stack_before_use_and_cancellation_stops_attempts()
    {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let moved = Arc::new(AtomicBool::new(false));
        let mods: mod_api::Mods = vec![ModEntry::new(
            "consumed-stack-proof",
            Box::new(ConsumptionProbe(Arc::clone(&heard), Arc::clone(&moved))),
        )]
        .into();
        mod_api::testing::engine_platform::with_mods(mods, || {
            sunrise_gameplay::game::native_guest_turn_tests::with_guests(|game| {
                game.with_turn(|game, lp| {
                    let at = Vec3::new(0.0, 65.0, 0.0);
                    sunrise_gameplay::game::native_guest_turn_tests::give_admitted_guest_body(
                        game,
                        lp,
                        12,
                        PlayerMotion::new(game.motion, at),
                        false,
                    );
                    game.as_player(lp, 12, |game, lp| {
                        lp.pl.permission = 4;
                        sunrise_gameplay::game::server_side::players::turn_mode_parts(
                            &mut lp.common.pl,
                            &mut lp.pl,
                        )
                        .set_mode(sunrise_core::game_mode::GameMode::Survival);
                        let mut consumed = ItemStack::new("minecraft:chorus_fruit", 7);
                        consumed.damage = 3;
                        consumed.data_mut().set_loot_name(
                            "minecraft:custom_name",
                            &serde_json::json!("Captured fruit"),
                        );
                        let snapshot = test_snapshot(&consumed);
                        lp.common.pl.inventory[lp.common.pl.selected] = Some(consumed.clone());
                        let info = game.items().get(&consumed.item).unwrap().clone();
                        let consumable = consumed.consumable(Some(&info)).unwrap().clone();
                        game.finish_consuming(lp, &info, &consumable, &consumed);
                        assert_eq!(
                            heard.lock().unwrap().as_slice(),
                            std::slice::from_ref(&snapshot)
                        );
                        assert_eq!(
                            game.held(&lp.common).unwrap().count,
                            6,
                            "veto stops teleport, not consumption"
                        );
                        assert_eq!(lp.common.pl.player.as_ref().unwrap().position, at);

                        // The source stack is explicit, even if the hand has since changed.
                        lp.common.pl.inventory[lp.common.pl.selected] =
                            Some(ItemStack::new("minecraft:stone", 1));
                        let mut expected_random =
                            lp.common.pl.player.as_ref().unwrap().random.clone();
                        for _ in 0..3 {
                            expected_random.next_double();
                        }
                        assert!(!game.teleport_randomly(
                            lp,
                            &TeleportConsume {
                                diameter: 16.0,
                                directional_particles: true,
                            },
                            &consumed
                        ));
                        assert_eq!(*heard.lock().unwrap(), [snapshot.clone(), snapshot]);
                        assert_eq!(
                            lp.common.pl.player.as_mut().unwrap().random.next_long(),
                            expected_random.next_long(),
                            "veto ends the effect after the first candidate's three draws"
                        );
                        assert_eq!(lp.common.pl.player.as_ref().unwrap().position, at);

                        moved.store(true, Ordering::SeqCst);
                        expected_random = lp.common.pl.player.as_ref().unwrap().random.clone();
                        for _ in 0..3 {
                            expected_random.next_double();
                        }
                        assert!(!game.teleport_randomly(
                            lp,
                            &TeleportConsume {
                                diameter: 16.0,
                                directional_particles: true,
                            },
                            &consumed
                        ));
                        assert_eq!(
                            lp.common.pl.player.as_ref().unwrap().position,
                            Vec3::new(3.0, 70.0, 3.0),
                            "a listener's direct move invalidates the consumption target"
                        );
                        assert_eq!(
                            lp.common.pl.player.as_mut().unwrap().random.next_long(),
                            expected_random.next_long()
                        );
                    })
                    .expect("guest 12 takes a turn");
                });
            })
        });
    }
}

#[cfg(any(test, feature = "parity-fixtures"))]
pub(crate) mod fox_consumption_hook_tests {
    use super::*;
    use mod_api::{
        EntityId, Flow, Hand, Hooks, ItemConsumptionTeleportEvent, ModEntry, ServerHost,
    };
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    };
    use sunrise_core::random::RandomSource;
    use sunrise_gameplay::game::native_entity_refs::tests::with_game;
    use sunrise_gameplay_common::game::api_values::test_snapshot;
    use sunrise_sim::mobs::{Mob, MobSyncedWork, fox};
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
            .by_id(EntityId::new(id)?)
            .and_then(|occupant| occupant.entity_key())
    }

    struct Probe {
        mode: Arc<AtomicU8>,
        heard: Arc<Mutex<Vec<(u32, mod_api::ItemStack)>>>,
        spawned: Arc<Mutex<Vec<u32>>>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for Probe {
        fn item_consumption_teleport(
            &self,
            host: &mut dyn ServerHost,
            event: &mut ItemConsumptionTeleportEvent<'_>,
        ) -> Flow {
            self.heard
                .lock()
                .unwrap()
                .push((event.consumer.entity().id().get(), event.consumed.clone()));
            assert_eq!(event.consumer.entity().position(host), Some(event.from));
            match self.mode.load(Ordering::SeqCst) {
                0 => Flow::Cancel,
                1 => {
                    *event.target = [4.5, 70.0, 4.5];
                    Flow::Continue
                }
                2 => {
                    assert!(
                        event
                            .consumer
                            .set_hand_item(
                                host,
                                Hand::Main,
                                Some(test_snapshot(&ItemStack::new("minecraft:stone", 1)))
                            )
                            .unwrap()
                    );
                    Flow::Continue
                }
                3 => {
                    assert!(
                        event
                            .consumer
                            .entity()
                            .teleport_to(host, [3.5, 64.0, 3.5], None)
                    );
                    Flow::Continue
                }
                4 => {
                    assert!(event.consumer.entity().discard(host));
                    Flow::Continue
                }
                5 => {
                    match event.consumer.entity().id().get() {
                        200 => {
                            assert_eq!(
                                event.from,
                                [8.5, 64.0, 8.5],
                                "the hook precedes this fox's movement"
                            );
                            // Full owning-host access, before this fox moves and
                            // before any later mob's AI/consumption step.
                            let next = host.entity(201).unwrap();
                            assert_eq!(next.position(host), Some([11.5, 64.0, 8.5]));
                            let next_living = host.living(next).unwrap();
                            assert_eq!(
                                next_living.with_hand_item(host, Hand::Main, |stack| stack.count()),
                                Some(7)
                            );
                            assert!(
                                next_living
                                    .set_hand_item(
                                        host,
                                        Hand::Main,
                                        Some(test_snapshot(&ItemStack::new("minecraft:stone", 1)))
                                    )
                                    .unwrap()
                            );
                            assert!(next.teleport_to(host, [12.5, 64.0, 8.5], None));
                            assert!(host.entity(202).unwrap().discard(host));
                            let level = host.level("minecraft:overworld").unwrap();
                            let spawned = level
                                .summon(host, "minecraft:cow", [2.5, 64.0, 2.5], Default::default())
                                .unwrap()
                                .unwrap();
                            self.spawned.lock().unwrap().push(spawned.id().get());
                            *event.target = [4.5, 70.0, 4.5];
                            Flow::Continue
                        }
                        204 => {
                            // The earlier fox resumed before this one, and the
                            // listener's unrelated actor writes survived it.
                            let first = host.living(host.entity(200).unwrap()).unwrap();
                            assert_eq!(
                                first.with_hand_item(host, Hand::Main, |stack| stack.count()),
                                Some(6)
                            );
                            let next = host.living(host.entity(201).unwrap()).unwrap();
                            assert_eq!(
                                next.with_hand_item(host, Hand::Main, |stack| stack.project())
                                    .flatten(),
                                Some(test_snapshot(&ItemStack::new("minecraft:stone", 1)))
                            );
                            assert!(host.entity(202).is_none());
                            Flow::Cancel
                        }
                        other => panic!("unexpected consumption by {other}"),
                    }
                }
                _ => unreachable!(),
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn fox_consumption_adapter_uses_full_host_and_preserves_listener_writes() {
        run_fox_consumption_adapter_uses_full_host_and_preserves_listener_writes();
    }

    pub(crate) fn run_fox_consumption_adapter_uses_full_host_and_preserves_listener_writes() {
        let mode = Arc::new(AtomicU8::new(0));
        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![ModEntry::new(
            "fox-consumption-proof",
            Box::new(Probe {
                mode: Arc::clone(&mode),
                heard: Arc::clone(&heard),
                spawned: Arc::new(Mutex::new(Vec::new())),
            }),
        )]
        .into();
        mod_api::testing::engine_platform::with_mods(mods, || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                    let stone = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:stone")
                        .unwrap();
                    for x in 0..16 {
                        for z in 0..16 {
                            lp.common.lv.world.set(x, 63, z, stone).unwrap();
                        }
                    }
                    let ty = game.res.mob_types().get("minecraft:fox").unwrap().clone();
                    for action in 0..5 {
                        mode.store(action, Ordering::SeqCst);
                        let id = 60 + u32::from(action);
                        let from = Vec3::new(8.5, 64.0, 8.5);
                        let mut actor = Mob::new(ty.clone(), 0.0);
                        let mut base = EntityBase::new(
                            EntityId::new(id).unwrap(),
                            actor.kind.type_key,
                            [0, 0, 0, id as i32],
                            from,
                            DEFAULT_MAX_AIR,
                        );
                        base.flags
                            .insert(sunrise_sim::store::base::BaseFlags::ON_GROUND);
                        base.fall_distance = 9.0;
                        actor.extra.ints[1] = 600;
                        let mut stack = ItemStack::new("minecraft:chorus_fruit", 7);
                        stack.data_mut().set_loot_name(
                            "minecraft:custom_name",
                            &serde_json::json!("Fox fruit"),
                        );
                        actor.extra.set_main_hand_stack(Some(stack.clone()));
                        let synced = MobSyncedWork::for_mob(&actor, None);
                        let mut events = Vec::new();
                        let decision = fox::ai_step_until_consumption(
                            &mut actor,
                            &base,
                            synced.read(),
                            &sunrise_gameplay::game::server_side::ServerAtRef {
                                g: &*game,
                                lp: &*lp,
                            }
                            .mob_world_base(&[]),
                            &mut events,
                        )
                        .expect("pause before effect draws and mouth replacement");
                        assert!(events.is_empty());
                        let mut expected_random = actor.random.clone();
                        // Independent Java Random state-advance budget before the
                        // teleport: emitParticlesAndSounds spends 1 boolean plus
                        // 3 floats for sound, 16 crumbs spend 4 floats each, and
                        // FoodProperties' sound triangle spends 2 floats: 70
                        // advances total. Discarded nextFloat advances the same
                        // 48-bit LCG state once, without copying emission logic.
                        for _ in 0..70 {
                            expected_random.next_float();
                        }
                        // The first teleport attempt consumes three doubles
                        // before any listener can cancel or replace the actor.
                        for _ in 0..3 {
                            expected_random.next_double();
                        }
                        game.admit_new_mob(lp, base, ColdBase::new(), actor);
                        let applied = game.apply_fox_consumption(lp, &decision);
                        assert_eq!(applied, action <= 1);
                        assert_eq!(
                            heard.lock().unwrap().last(),
                            Some(&(id, test_snapshot(&stack)))
                        );
                        let key = entity_key(lp, id);
                        let position = key
                            .and_then(|key| lp.common.lv.store.base(key))
                            .map(|base| base.position());
                        let fall_distance = key
                            .and_then(|key| lp.common.lv.store.base(key))
                            .map(|base| base.fall_distance);
                        let actor = key.and_then(|key| lp.common.lv.bodies.mobs.get_mut(key));
                        match action {
                            0 => {
                                let m = actor.unwrap();
                                assert_eq!(position, Some(from));
                                assert_eq!(m.extra.main_hand_stack().unwrap().count, 6);
                                assert_eq!(m.extra.ints[1], 0);
                                assert_eq!(m.random.next_long(), expected_random.next_long());
                            }
                            1 => {
                                let m = actor.unwrap();
                                assert_eq!(position, Some(Vec3::new(4.5, 64.0, 4.5)));
                                assert_eq!(m.extra.main_hand_stack().unwrap().count, 6);
                                assert_eq!(fall_distance, Some(0.0));
                                assert_eq!(m.random.next_long(), expected_random.next_long());
                            }
                            2 => {
                                let m = actor.unwrap();
                                assert_eq!(position, Some(from));
                                assert_eq!(
                                    &*m.extra.main_hand_stack().unwrap().item,
                                    "minecraft:stone"
                                );
                                assert_eq!(m.random.next_long(), expected_random.next_long());
                            }
                            3 => {
                                let m = actor.unwrap();
                                assert_eq!(position, Some(Vec3::new(3.5, 64.0, 3.5)));
                                assert_eq!(m.extra.main_hand_stack(), Some(&stack));
                                assert_eq!(m.random.next_long(), expected_random.next_long());
                            }
                            4 => assert!(actor.is_none()),
                            _ => unreachable!(),
                        }
                    }
                    assert_eq!(
                        heard.lock().unwrap().len(),
                        5,
                        "one callback per first attempt"
                    );
                });
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn fox_tick_pauses_before_movement_and_next_actor_and_preserves_full_host_writes() {
        run_fox_tick_pauses_before_movement_and_next_actor_and_preserves_full_host_writes();
    }

    pub(crate) fn run_fox_tick_pauses_before_movement_and_next_actor_and_preserves_full_host_writes()
     {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let spawned = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![ModEntry::new(
            "fox-tick-consumption-proof",
            Box::new(Probe {
                mode: Arc::new(AtomicU8::new(5)),
                heard: Arc::clone(&heard),
                spawned: Arc::clone(&spawned),
            }),
        )]
        .into();
        mod_api::testing::engine_platform::with_mods(mods, || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    // Legacy summon checks the actual server owner as well as
                    // the opened native lifecycle, like the production server does.
                    game.options.dedicated = Some(Vec::new());
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                    let stone = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:stone")
                        .unwrap();
                    for x in 0..16 {
                        for z in 0..16 {
                            lp.common.lv.world.set(x, 63, z, stone).unwrap();
                        }
                    }
                    game.server.next_entity = 300;
                    let ty = game.res.mob_types().get("minecraft:fox").unwrap().clone();
                    for (id, x) in [(200, 8.5), (201, 11.5), (202, 13.5), (204, 6.5)] {
                        let mut actor = Mob::new(ty.clone(), 0.0);
                        let mut base = EntityBase::new(
                            EntityId::new(id).unwrap(),
                            actor.kind.type_key,
                            [0, 0, 0, id as i32],
                            Vec3::new(x, 64.0, 8.5),
                            DEFAULT_MAX_AIR,
                        );
                        actor.persistent = true;
                        base.flags
                            .insert(sunrise_sim::store::base::BaseFlags::ON_GROUND);
                        actor.extra.ints[1] = 600;
                        actor
                            .extra
                            .set_main_hand_stack(Some(ItemStack::new("minecraft:chorus_fruit", 7)));
                        if id == 200 {
                            base.velocity = Vec3::new(0.2, 0.0, 0.0);
                        }
                        game.admit_new_mob(lp, base, ColdBase::new(), actor);
                    }
                    game.tick_creature_entities(lp).unwrap();
                    let heard = heard.lock().unwrap();
                    assert_eq!(
                        heard.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
                        [200, 204]
                    );
                    assert!(heard.iter().all(|(_, stack)| stack.count() == 7));
                    let first_key = entity_key(lp, 200).unwrap();
                    let first = lp.common.lv.bodies.mobs.get(first_key).unwrap();
                    assert_eq!(
                        lp.common.lv.store.base(first_key).unwrap().tick_count,
                        1,
                        "base tick must not repeat after the callback"
                    );
                    assert_eq!(
                        first.server_old().pos,
                        Vec3::new(4.5, 64.0, 4.5),
                        "the normal teleport resets interpolation before resumed movement"
                    );
                    assert_eq!(first.extra.main_hand_stack().unwrap().count, 6);
                    assert!(
                        lp.common.lv.store.base(first_key).unwrap().position().x < 6.0,
                        "movement resumes at the redirected landing"
                    );
                    let next_key = entity_key(lp, 201).unwrap();
                    let next = lp.common.lv.bodies.mobs.get(next_key).unwrap();
                    assert_eq!(lp.common.lv.store.base(next_key).unwrap().tick_count, 1);
                    assert_eq!(
                        &*next.extra.main_hand_stack().unwrap().item,
                        "minecraft:stone"
                    );
                    assert_eq!(next.server_old().pos, Vec3::new(12.5, 64.0, 8.5));
                    assert!(entity_key(lp, 202).is_none());
                    let last_key = entity_key(lp, 204).unwrap();
                    let last = lp.common.lv.bodies.mobs.get(last_key).unwrap();
                    assert_eq!(lp.common.lv.store.base(last_key).unwrap().tick_count, 1);
                    assert_eq!(last.extra.main_hand_stack().unwrap().count, 6);
                    let spawned = spawned.lock().unwrap();
                    assert_eq!(spawned.len(), 1);
                    let cow_key = entity_key(lp, spawned[0]).unwrap();
                    assert_eq!(
                        lp.common.lv.store.base(cow_key).unwrap().tick_count,
                        0,
                        "a listener's new entity waits until the next batch"
                    );
                });
            })
        });
    }
}
