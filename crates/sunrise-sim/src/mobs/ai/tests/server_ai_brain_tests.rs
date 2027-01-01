use super::super::piglin::{Activity, angry_at, set_angry_at};
use super::*;
use crate::mobs::world::{test_player, with_prepared_built_test_world, with_prepared_test_world};
use std::sync::Arc;

/// What `server_ai_step` alone leaves on a piglin whose target lies dead (its celebration ticks and spot, and its `ADMIRING_DISABLED` time to live) and on a brute (its `ANGRY_AT` time to live).
fn brain_after_one_step(
    w: &MobWorld,
    types: &super::super::MobTypes,
) -> (i32, bool, Option<i32>, Option<i32>) {
    let mut world = w.clone();
    let mut player = test_player(Vec3::new(3.5, 64.0, 0.5));
    player.alive = false;
    world.player = Some(player);
    let mut level = crate::health::TestLevel::new(0);
    let mut events = Vec::new();
    let kind = |name: &str| Arc::new(types.types[name].clone());
    let mut piglin = Mob::new(kind("minecraft:piglin"), 0.0);
    let mut piglin_base = crate::mobs::living::test_base(&piglin, 1, Vec3::new(0.5, 64.0, 0.5));
    let mut piglin_synced = MobSyncedWork::for_mob(&piglin, None);
    piglin.ai.target = Some(Who::Player);
    piglin.extra.piglin.admire_disabled.set(5);
    let _ = server_ai_step(
        &mut piglin,
        &mut piglin_base,
        &mut piglin_synced,
        &world,
        &mut level.level(),
        &mut events,
        false,
    );
    let mut brute = Mob::new(kind("minecraft:piglin_brute"), 0.0);
    let mut brute_base = crate::mobs::living::test_base(&brute, 2, Vec3::new(0.5, 64.0, 2.5));
    let mut brute_synced = MobSyncedWork::for_mob(&brute, None);
    set_angry_at(&mut brute, 5);
    let _ = server_ai_step(
        &mut brute,
        &mut brute_base,
        &mut brute_synced,
        &world,
        &mut level.level(),
        &mut events,
        false,
    );
    (
        piglin.extra.scratch[1],
        piglin.extra.home.is_some(),
        piglin.extra.piglin.admire_disabled.left(),
        angry_at(&brute),
    )
}

/// `Piglin` and `PiglinBrute.customServerAiStep` run the brain inside `Mob.serverAiStep`: a killed target starts the piglin's celebration, its memories run down, and the brute's `ANGRY_AT` runs down, all within `server_ai_step`, so a mod's row that skips the step skips them too.
#[test]
#[ignore = "daily"]
fn the_piglin_brain_runs_inside_server_ai_step() {
    let mut outcome = None;
    with_prepared_test_world(&[], |w, types| {
        outcome = Some(brain_after_one_step(w, types))
    });
    let (celebration, spot, admire_disabled, anger) = outcome.unwrap();
    assert!(celebration > 0 && spot, "the celebration starts");
    assert_eq!((admire_disabled, anger), (Some(4), Some(4)));
}

/// A mob of `name` at `at`, one tick from converting (`timeInOverworld` at 300), its sensors due this tick (`timeToTick` 1), a repellent remembered that isn't there, an `ANGRY_AT` with 3 ticks left and, for a piglin, a seen item's `ADMIRING_ITEM` with 3 ticks left and a held gold ingot whose `ADMIRING_ITEM` runs out this tick.
fn about_to_convert(
    types: &super::super::MobTypes,
    name: &str,
) -> (Mob, EntityBase, MobSyncedWork) {
    let mut m = Mob::new(Arc::new(types.types[name].clone()), 0.0);
    let base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.5, 64.0, 0.5));
    let synced = MobSyncedWork::for_mob(&m, None);
    m.extra.counter2 = 300;
    m.extra.piglin.sensor_wait = 1;
    m.extra.repellent = Some([7, 7, 7]);
    set_angry_at(&mut m, 3);
    if m.species() == Species::Piglin {
        m.extra.piglin.seen_admire.set(3);
        m.extra.set_slot_id(
            sunrise_items::equipment::OFFHAND,
            Some("minecraft:gold_ingot".into()),
        );
        m.extra.using_item = 1;
    }
    (m, base, synced)
}

/// What one whole tick of `m` leaves: whether it converted or finished admiring, its zombification count, its sensors' wait and remembered repellent, its `ANGRY_AT`, its seen item's `ADMIRING_ITEM` and its held item's.
#[derive(Debug, PartialEq)]
struct After {
    converted: bool,
    finished_admiring: bool,
    conversion: i32,
    sensor_wait: i32,
    repellent: Option<[i32; 3]>,
    angry_at: Option<i32>,
    seen_admire: Option<i32>,
    held_admire: i32,
}

fn one_tick(
    w: &MobWorld,
    (mut m, mut base, mut synced): (Mob, EntityBase, MobSyncedWork),
) -> After {
    let mut level = crate::health::TestLevel::new(0);
    let mut events = Vec::new();
    let old_pos = m.server_old().pos;
    tick(
        &mut MobTurn {
            mob: &mut m,
            base: &mut base,
            synced: &mut synced,
        },
        old_pos,
        w,
        &mut level.level(),
        &mut events,
    );
    After {
        converted: events.iter().any(|e| matches!(e, MobEvent::Convert { .. })),
        finished_admiring: events
            .iter()
            .any(|e| matches!(e, MobEvent::FinishAdmiring { .. })),
        conversion: m.extra.counter2,
        sensor_wait: m.extra.piglin.sensor_wait,
        repellent: m.extra.repellent,
        angry_at: angry_at(&m),
        seen_admire: m.extra.piglin.seen_admire.left(),
        held_admire: m.extra.using_item,
    }
}

/// The copy a native row with a cancelling `HEAD` on `Mob.serverAiStep` builds: its helper (the `lower` fixture's `server_ai`, cancelling) returns `Break(value)`, and the copy returns `value` before the body.
fn cancelling_row(
    m: &mut Mob,
    _: &MobWorld<'_>,
    _: &mut DamageLevel<'_>,
    _: &mut Vec<MobEvent>,
    _: bool,
) -> ControlFlow<AiPause> {
    fn server_ai(m: &Mob) -> ControlFlow<ControlFlow<AiPause>> {
        let _ = m;
        ControlFlow::Break(ControlFlow::Continue(()))
    }
    match server_ai(&*m) {
        ControlFlow::Break(value) => value,
        ControlFlow::Continue(()) => unreachable!("the row cancels at HEAD"),
    }
}

/// A native row that cancels `Mob.serverAiStep` at `HEAD`, installed in the step's slot, skips all of the piglin's, brute's and hoglin's brain and conversion with it: no memory runs out or finishes a barter, the sensors neither count down nor scan, and the zombification neither counts nor converts. The same tick without the row does all of it.
#[test]
#[ignore = "daily"]
fn a_row_cancelling_server_ai_step_skips_the_brain_and_the_conversion() {
    with_prepared_test_world(&[], |w, types| {
        let mut world = w.clone();
        world.player = None;
        for name in [
            "minecraft:piglin",
            "minecraft:piglin_brute",
            "minecraft:hoglin",
        ] {
            let piglin = name == "minecraft:piglin";
            let hoglin = name == "minecraft:hoglin";
            let skipped = server_ai_slot::with_copy(cancelling_row, || {
                one_tick(&world, about_to_convert(types, name))
            });
            assert_eq!(
                skipped,
                After {
                    converted: false,
                    finished_admiring: false,
                    conversion: 300,
                    sensor_wait: 1,
                    repellent: Some([7, 7, 7]),
                    angry_at: Some(3),
                    seen_admire: piglin.then_some(3),
                    held_admire: i32::from(piglin),
                },
                "{name}, step cancelled by the row"
            );
            let ran = one_tick(&world, about_to_convert(types, name));
            assert!(ran.converted, "{name} converts when its step runs");
            assert_eq!(ran.angry_at, Some(2), "{name}'s ANGRY_AT runs down");
            assert_eq!(ran.finished_admiring, piglin, "{name} finishes admiring");
            if piglin || hoglin {
                assert_eq!(
                    (ran.sensor_wait, ran.repellent),
                    (20, None),
                    "{name}'s sensors scan"
                );
            }
        }
    });
}

/// A stone floor wide enough to walk 16 blocks away on, and `block` at (0, 64, 0).
fn repellent_floor(
    block: &'static str,
) -> impl FnOnce(&mut crate::world::World, &sunrise_world::registry::BlockRegistry) {
    move |world, registry| {
        let stone = registry.default_state("minecraft:stone").unwrap();
        for cx in -3..3 {
            for cz in -3..3 {
                world
                    .chunks
                    .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
            }
        }
        for x in -48..48 {
            for z in -48..48 {
                world.set(x, 63, z, stone).unwrap();
            }
        }
        world
            .set(0, 64, 0, registry.default_state(block).unwrap())
            .unwrap();
    }
}

/// As [`a_repellent_scanned_this_tick_is_avoided_this_tick`], on a tick where `Mob.serverAiStep`'s goal selectors only tick the goals already running (an odd `tickCount + id` past the first ticks): the avoid behaviour is the brain's, which `Brain.startEachNonRunningBehavior` tries on every tick, so it still starts on the scan's tick.
#[test]
#[ignore = "daily"]
fn a_repellent_scanned_on_a_running_goals_only_tick_is_avoided_that_tick() {
    for (name, block, goal) in [
        (
            "minecraft:piglin",
            "minecraft:soul_lantern",
            "PiglinAvoidRepellent",
        ),
        (
            "minecraft:hoglin",
            "minecraft:warped_fungus",
            "HoglinAvoidRepellent",
        ),
    ] {
        with_prepared_built_test_world(&[], repellent_floor(block), |w, types| {
            let mut world = w.clone();
            world.player = None;
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut m = Mob::new(Arc::new(types.types[name].clone()), 0.0);
            m.random = sunrise_core::random::LegacyRandom::new(2);
            let mut base = crate::mobs::living::test_base(&m, 2, Vec3::new(3.5, 64.0, 0.5));
            let mut synced = MobSyncedWork::for_mob(&m, None);
            // `tickCount` 5, id 2: 7 is odd, so only the running goals tick.
            base.tick_count = 5;
            m.extra.piglin.sensor_wait = 1;
            base.flags.insert(BaseFlags::ON_GROUND);
            let _ = server_ai_step(
                &mut m,
                &mut base,
                &mut synced,
                &world,
                &mut level.level(),
                &mut events,
                false,
            );
            assert_eq!(m.extra.repellent, Some([0, 64, 0]), "{name} scans");
            assert!(
                m.ai.goals.is_running(goal),
                "{name}: {:?}",
                m.ai.goals.running_names()
            );
        });
    }
}

/// `Brain.tick` runs the sensors before the behaviours: on the tick `PiglinSpecificSensor` finds a soul lantern 3 blocks away, `PiglinAi.avoidRepellent` (the idle activity's `SetWalkTargetAwayFrom.pos(NEAREST_REPELLENT, ..)`) already walks away from it, as `HoglinSpecificSensor` and the hoglin's for a warped fungus.
#[test]
#[ignore = "daily"]
fn a_repellent_scanned_this_tick_is_avoided_this_tick() {
    for (name, block, goal) in [
        (
            "minecraft:piglin",
            "minecraft:soul_lantern",
            "PiglinAvoidRepellent",
        ),
        (
            "minecraft:hoglin",
            "minecraft:warped_fungus",
            "HoglinAvoidRepellent",
        ),
    ] {
        with_prepared_built_test_world(
            &[],
            move |world: &mut crate::world::World,
                  registry: &sunrise_world::registry::BlockRegistry| {
                // A stone floor wide enough to walk 16 blocks away on, and the repellent at (0, 64, 0).
                let stone = registry.default_state("minecraft:stone").unwrap();
                for cx in -3..3 {
                    for cz in -3..3 {
                        world
                            .chunks
                            .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                    }
                }
                for x in -48..48 {
                    for z in -48..48 {
                        world.set(x, 63, z, stone).unwrap();
                    }
                }
                world
                    .set(0, 64, 0, registry.default_state(block).unwrap())
                    .unwrap();
            },
            |w, types| {
                let mut world = w.clone();
                world.player = None;
                let mut level = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut m = Mob::new(Arc::new(types.types[name].clone()), 0.0);
                m.random = sunrise_core::random::LegacyRandom::new(2);
                let mut base = crate::mobs::living::test_base(&m, 2, Vec3::new(3.5, 64.0, 0.5));
                let mut synced = MobSyncedWork::for_mob(&m, None);
                m.extra.piglin.sensor_wait = 1;
                // Standing on the floor, as after a tick there.
                base.flags.insert(BaseFlags::ON_GROUND);
                let _ = server_ai_step(
                    &mut m,
                    &mut base,
                    &mut synced,
                    &world,
                    &mut level.level(),
                    &mut events,
                    false,
                );
                assert_eq!(m.extra.repellent, Some([0, 64, 0]), "{name} scans");
                assert!(
                    m.ai.goals.is_running(goal),
                    "{name}: {:?}",
                    m.ai.goals.running_names()
                );
            },
        );
    }
}

/// `Brain.tick` forgets an `ANGRY_AT` whose time to live is already 0 before the behaviours and `PiglinAi.updateActivity`: without it, a piglin's target that wears gold is no longer valid and goes, and the piglin stays idle. One tick earlier the memory, with 0 ticks left, is still there, and the piglin fights.
#[test]
#[ignore = "daily"]
fn an_angry_at_that_runs_out_drops_a_gold_wearer_before_the_activity() {
    with_prepared_test_world(&[], |w, types| {
        let mut world = w.clone();
        let mut player = test_player(Vec3::new(4.5, 64.0, 0.5));
        player.gold_armor = true;
        world.player = Some(player);
        let fight = |anger: i32| {
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut m = Mob::new(Arc::new(types.types["minecraft:piglin"].clone()), 0.0);
            let mut base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.5, 64.0, 0.5));
            let mut synced = MobSyncedWork::for_mob(&m, None);
            m.ai.target = Some(Who::Player);
            m.extra.anger = anger;
            let _ = server_ai_step(
                &mut m,
                &mut base,
                &mut synced,
                &world,
                &mut level.level(),
                &mut events,
                false,
            );
            (m.ai.target, m.extra.piglin.activity, angry_at(&m))
        };
        // `ANGRY_AT` with 1 tick left: it counts down to 0 and stays.
        assert_eq!(
            fight(2),
            (Some(Who::Player), Activity::Fight, Some(0)),
            "the last angry tick"
        );
        // `ANGRY_AT` with 0 ticks left: it goes first.
        assert_eq!(fight(1), (None, Activity::Idle, None), "the memory ran out");
    });
}

/// `Piglin.customServerAiStep` is `Brain.tick`, then `PiglinAi.updateActivity`. In `Brain.tick`, `forgetOutdatedMemories` clears a memory only once its time to live is already 0 (`MemorySlot.tick`) and otherwise counts it down, so a seen item's `ADMIRING_ITEM` with one tick left is still there for that tick's `updateActivity`: the piglin admires through that tick and goes idle on the next.
#[test]
#[ignore = "daily"]
fn a_piglin_admires_through_the_last_tick_of_its_memory() {
    with_prepared_test_world(&[], |w, types| {
        let mut world = w.clone();
        world.player = None;
        let mut level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut m = Mob::new(Arc::new(types.types["minecraft:piglin"].clone()), 0.0);
        let mut base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.5, 64.0, 0.5));
        let mut synced = MobSyncedWork::for_mob(&m, None);
        m.extra.piglin.seen_admire.set(1);
        m.extra.piglin.activity = Activity::Admire;
        let _ = server_ai_step(
            &mut m,
            &mut base,
            &mut synced,
            &world,
            &mut level.level(),
            &mut events,
            false,
        );
        assert_eq!(
            (m.extra.piglin.activity, m.extra.piglin.seen_admire.left()),
            (Activity::Admire, Some(0)),
            "the last tick still admires"
        );
        let _ = server_ai_step(
            &mut m,
            &mut base,
            &mut synced,
            &world,
            &mut level.level(),
            &mut events,
            false,
        );
        assert_eq!(m.extra.piglin.activity, Activity::Idle);
    });
}

/// A piglin admiring a held gold ingot: its `ADMIRING_ITEM` (`admireGoldItem`) runs out in `Brain.tick`, where `StopHoldingItemIfNoLongerAdmiring` finishes it (the game barters the ingot) before `updateActivity`, which then finds the piglin idle. On a tick it also converts, the finish comes first: the ingot isn't dropped at its feet as an interrupted admiring would be, and the zombified piglin doesn't carry it.
#[test]
#[ignore = "daily"]
fn a_held_items_admiring_ends_in_the_brain_before_the_activity_and_the_conversion() {
    with_prepared_test_world(&[], |w, types| {
        let mut world = w.clone();
        world.player = None;
        let piglin = |held: i32, conversion: i32| {
            let mut m = Mob::new(Arc::new(types.types["minecraft:piglin"].clone()), 0.0);
            let base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.5, 64.0, 0.5));
            let synced = MobSyncedWork::for_mob(&m, None);
            m.extra.set_slot_id(
                sunrise_items::equipment::OFFHAND,
                Some("minecraft:gold_ingot".into()),
            );
            m.extra.using_item = held;
            m.extra.counter2 = conversion;
            m.extra.piglin.activity = Activity::Admire;
            (m, base, synced)
        };
        let finished = |events: &[MobEvent]| {
            events
                .iter()
                .position(|e| matches!(e, MobEvent::FinishAdmiring { mob: 1 }))
        };
        let mut level = crate::health::TestLevel::new(0);
        // `using_item` keeps the memory as `Ttl` does: at 2, it counts down to its last tick (time to live 0) and stays; at 1, it runs out.
        let (mut m, mut base, mut synced) = piglin(2, 0);
        let mut events = Vec::new();
        let _ = server_ai_step(
            &mut m,
            &mut base,
            &mut synced,
            &world,
            &mut level.level(),
            &mut events,
            false,
        );
        assert_eq!(m.extra.piglin.activity, Activity::Admire, "the last tick");
        assert_eq!(finished(&events), None);
        // Ran out: finished in the brain, and idle in the same tick.
        let mut events = Vec::new();
        let _ = server_ai_step(
            &mut m,
            &mut base,
            &mut synced,
            &world,
            &mut level.level(),
            &mut events,
            false,
        );
        assert!(finished(&events).is_some(), "the brain finishes it");
        assert_eq!(m.extra.piglin.activity, Activity::Idle);
        // Running out on the conversion tick.
        let (mut m, mut base, mut synced) = piglin(1, 300);
        let mut events = Vec::new();
        let _ = server_ai_step(
            &mut m,
            &mut base,
            &mut synced,
            &world,
            &mut level.level(),
            &mut events,
            false,
        );
        let convert = events
            .iter()
            .position(|e| matches!(e, MobEvent::Convert { .. }))
            .expect("the piglin converts");
        let finish = finished(&events).expect("the brain finishes the admiring");
        assert!(finish < convert, "finished before the conversion");
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, MobEvent::DropItem { .. })),
            "the ingot is not dropped: {events:?}"
        );
        // What the zombified piglin carries is the game's to settle, once it has handled the `FinishAdmiring` (`game::piglin_conversion_tests`).
    });
}

/// A piglin converting while it walks onto a slime block: `Mob.convertTo` takes its place where it stood before `travel`, and discards it, so the discarded piglin's block effects (`Entity.applyEffectsFromBlocks`: `isAffectedByBlocks` is false once removed) don't run: `SlimeBlock.stepOn` doesn't slow it, as `TurtleEggBlock.stepOn` wouldn't crack an egg under it. A piglin that doesn't convert is slowed. (A hot floor can't show it: `isInvulnerableToBase` already spares a removed mob.)
#[test]
#[ignore = "daily"]
fn a_converted_piglin_takes_no_block_effects_after_its_conversion() {
    // Where the zombified piglin took its place, and the discarded piglin's sideways speed.
    let walk = |under: &'static str, conversion: i32| {
        let mut outcome = None;
        with_prepared_built_test_world(
            &[],
            super::hurt_teleport_contact_tests::build(under, "minecraft:air"),
            |w, types| {
                let mut world = w.clone();
                world.player = None;
                let mut level = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut m = Mob::new(Arc::new(types.types["minecraft:piglin"].clone()), 0.0);
                let mut base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.5, 64.0, 0.5));
                let mut synced = MobSyncedWork::for_mob(&m, None);
                // Walking, and pressed onto the floor so that the move lands it there.
                base.velocity = Vec3::new(0.3, -0.08, 0.0);
                m.extra.counter2 = conversion;
                let old_pos = m.server_old().pos;
                tick(
                    &mut MobTurn {
                        mob: &mut m,
                        base: &mut base,
                        synced: &mut synced,
                    },
                    old_pos,
                    &world,
                    &mut level.level(),
                    &mut events,
                );
                let converted_at = events.iter().find_map(|e| match e {
                    MobEvent::Convert { from_base, .. } => Some(from_base.position()),
                    _ => None,
                });
                outcome = Some((converted_at, [base.velocity.x, base.velocity.z]));
            },
        );
        outcome.unwrap()
    };
    let (converted_at, on_slime) = walk("minecraft:slime_block", 300);
    assert_eq!(
        converted_at,
        Some(Vec3::new(0.5, 64.0, 0.5)),
        "the zombified piglin takes its place before travel"
    );
    let (_, on_stone) = walk("minecraft:stone", 300);
    assert_eq!(
        on_slime, on_stone,
        "the discarded piglin's stepOn doesn't run"
    );
    let (_, staying_on_slime) = walk("minecraft:slime_block", 0);
    let (_, staying_on_stone) = walk("minecraft:stone", 0);
    assert_ne!(
        staying_on_slime, staying_on_stone,
        "a piglin that doesn't convert is slowed by the slime block"
    );
}

/// `PiglinBrute.customServerAiStep` runs `updateActivity` and `maybePlayActivitySound` inside `Mob.serverAiStep`, which `LivingEntity.aiStep` calls before `travel`: a moving brute that starts fighting growls where it stood before it moved.
#[test]
#[ignore = "daily"]
fn a_moving_brutes_fight_growl_comes_from_before_travel() {
    with_prepared_test_world(&[], |w, types| {
        let mut world = w.clone();
        world.player = Some(test_player(Vec3::new(4.5, 64.0, 0.5)));
        let mut level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut m = Mob::new(Arc::new(types.types["minecraft:piglin_brute"].clone()), 0.0);
        let mut base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.5, 64.0, 0.5));
        let mut synced = MobSyncedWork::for_mob(&m, None);
        m.ai.target = Some(Who::Player);
        m.extra.piglin.activity = Activity::Idle;
        base.velocity = Vec3::new(0.3, 0.0, 0.0);
        let before = [base.position().x, base.position().y, base.position().z];
        let old_pos = m.server_old().pos;
        tick(
            &mut MobTurn {
                mob: &mut m,
                base: &mut base,
                synced: &mut synced,
            },
            old_pos,
            &world,
            &mut level.level(),
            &mut events,
        );
        assert_ne!(
            [base.position().x, base.position().y, base.position().z],
            before,
            "it moved"
        );
        let growls: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                MobEvent::Sound("entity.piglin_brute.angry", at, ..) => Some(*at),
                _ => None,
            })
            .collect();
        assert!(!growls.is_empty(), "the fight starts with a growl");
        assert!(
            growls.iter().all(|at| *at == before),
            "{growls:?} != {before:?}"
        );
    });
}
