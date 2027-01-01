use super::*;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

/// What the test's fire does, as a part's callback would: it queues a push and a wither effect, and can kill or panic on later contacts. The mod_api dispatch hop this stands for is the player's, the item's and the the projectile's tests' to prove; the mob tests here prove the walk, its arms, the flush and the containment. Each fixture installs the hook and resolves effects in its own process.
static CONTACTS: Mutex<Vec<[i32; 3]>> = Mutex::new(Vec::new());
static KILL_AFTER: AtomicUsize = AtomicUsize::new(usize::MAX);
static PANIC_AFTER: AtomicUsize = AtomicUsize::new(usize::MAX);
static ENABLED: AtomicBool = AtomicBool::new(false);
std::thread_local! {
    static KILL_DAMAGE: std::cell::Cell<Option<mod_api::DamageTypeKey>> = const { std::cell::Cell::new(None) };
}

fn in_contact_test_process(test: &str) -> bool {
    const CHILD: &str = "SUNRISE_TEST_MOB_CONTACT_CHILD";
    let module = module_path!().split_once("::").unwrap().1;
    let name = format!("{module}::{test}");
    if std::env::var_os(CHILD).is_some_and(|value| value == name.as_str()) {
        return true;
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([&name, "--exact", "--include-ignored", "--test-threads=1"])
        .env(CHILD, &name)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("test result: ok. 1 passed;"),
        "{name} failed in its own process:\n{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    false
}

fn reset(kill: usize, panic: usize, enabled: bool) {
    mod_api::__private::resolve_effects(
        sunrise_game_data::potions::all_effects()
            .map(|def| sunrise_game_data::potions::namespaced(def.id)),
        |id| sunrise_game_data::potions::effect(id).map(|e| e.index),
        |_| true,
    )
    .unwrap();
    CONTACTS.lock().unwrap().clear();
    KILL_AFTER.store(kill, Ordering::SeqCst);
    PANIC_AFTER.store(panic, Ordering::SeqCst);
    ENABLED.store(enabled, Ordering::SeqCst);
}

/// What the fire's callback does, as a part's would.
fn fire_like_a_part(at: sunrise_core::position::BlockPos, effects: &mut mod_api::InsideEffects) {
    let mut contacts = CONTACTS.lock().unwrap();
    contacts.push([at.x, at.y, at.z]);
    let seen = contacts.len();
    drop(contacts);
    if seen > PANIC_AFTER.load(Ordering::SeqCst) {
        panic!("an entity_inside part panics");
    }
    if seen > KILL_AFTER.load(Ordering::SeqCst) {
        effects.run_after(mod_api::InsideEffect::Freeze, |view| {
            view.hurt("minecraft:generic", 1000.0);
        });
    }
    effects.run_after(mod_api::InsideEffect::Freeze, |view| {
        view.push([0.5, 0.0, 0.0]);
    });
    let wither =
        mod_api::__private::effect_key("minecraft:wither").expect("an effect key resolves");
    effects.run_after(mod_api::InsideEffect::Freeze, move |view| {
        view.add_effect(wither, 40, 0);
    });
}

fn install_walk_hooks() {
    let _ = crate::block_contact::HOOKS.set(crate::block_contact::Hooks {
        step_listens: |_| false,
        step_on: |_, _, _| Vec::new(),
        any_inside: || ENABLED.load(Ordering::SeqCst),
        inside_listens: |_| ENABLED.load(Ordering::SeqCst),
        pass_listens: |_| false,
        fall_listens: |_| false,
        bounce_listens: |_| false,
        fall_on: |_, _, _, _, _, _| {},
        bounce_on: |_, _, _, _, _| {},
        // The production binding's own shape: each part's callback staged into its own collector and absorbed only on normal return.
        inside_fire: |_level, _dimension, _entity, _kind, _state, at, _precise, effects| {
            effects.stage("mob-inside-walk-test", |staged| {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    fire_like_a_part(at, staged);
                }))
                .is_ok()
            });
        },
        state_to_api: |_| None,
        state_to_engine: |_| None,
    });
}

/// The tests' mob: a zombie whose move crosses two stone blocks.
fn mob_at_move(types: &super::super::MobTypes) -> (Mob, EntityBase, MobSyncedWork) {
    let kind = Arc::new(types.types["minecraft:zombie"].clone());
    let mut mob = Mob::new(kind, 0.0);
    let mob_base = crate::mobs::living::test_base(&mob, 1, Vec3::new(2.5, 64.0, 1.5));
    mob.previous = Vec3::new(0.5, 64.0, 1.5);
    let mob_synced = MobSyncedWork::for_mob(&mob, None);
    (mob, mob_base, mob_synced)
}

/// The fire's pushes and its wither effect reach the mob in its own tick, one contact a block, in the shared walk's order.
#[test]
#[ignore = "daily"]
fn a_part_pushes_a_mob_once_a_block_in_walk_order() {
    if !in_contact_test_process("a_part_pushes_a_mob_once_a_block_in_walk_order") {
        return;
    }
    reset(usize::MAX, usize::MAX, true);
    crate::mobs::world::with_prepared_built_test_world(
        &[],
        |world, registry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in [1, 2] {
                world.set(x, 64, 1, stone).unwrap();
            }
            install_walk_hooks();
        },
        |w, types| {
            let (mut mob, mut mob_base, mut mob_synced) = mob_at_move(types);
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let before = mob_base.velocity.x;
            crate::block_contact::in_level(
                crate::parallel::TickThread::mint(),
                Some("minecraft:overworld"),
                || {
                    effects_from_blocks(
                        &mut mob,
                        &mut mob_base,
                        &mut mob_synced,
                        w,
                        &mut level.level(),
                        &mut events,
                    );
                },
            );
            assert_eq!(
                *CONTACTS.lock().unwrap(),
                vec![[1, 64, 1], [2, 64, 1]],
                "one contact a block, in the walk's order"
            );
            assert!(
                (mob_base.velocity.x - before - 1.0).abs() < 1e-9,
                "both pushes reached the mob"
            );
            assert!(
                mob.extra
                    .effects
                    .iter()
                    .any(|effect| effect.id == "minecraft:wither" && effect.duration == 40),
                "the wither effect reached the mob's own list"
            );
            assert!(crate::block_contact::take_pending().is_empty());
        },
    );
}

/// A killing write stops the mob's flush: the walk still reaches both blocks, the writes after the death never apply.
#[test]
#[ignore = "daily"]
fn a_killing_write_stops_the_mobs_flush() {
    if !in_contact_test_process("a_killing_write_stops_the_mobs_flush") {
        return;
    }
    crate::mobs::world::with_prepared_built_contact_test_world(
        |world, registry| {
            reset(0, usize::MAX, true);
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in [1, 2] {
                world.set(x, 64, 1, stone).unwrap();
            }
            install_walk_hooks();
        },
        |w, types, generic| {
            KILL_DAMAGE.set(Some(generic));
            let (mut mob, mut mob_base, mut mob_synced) = mob_at_move(types);
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let before = mob_base.velocity.x;
            crate::block_contact::in_level(
                crate::parallel::TickThread::mint(),
                Some("minecraft:overworld"),
                || {
                    effects_from_blocks(
                        &mut mob,
                        &mut mob_base,
                        &mut mob_synced,
                        w,
                        &mut level.level(),
                        &mut events,
                    );
                },
            );
            assert_eq!(CONTACTS.lock().unwrap().len(), 2);
            assert!(!mob_synced.alive(), "the killing write applied");
            assert_eq!(
                mob_base.velocity.x.to_bits(),
                before.to_bits(),
                "the writes after the death never apply"
            );
            assert!(!mob.has_effect("minecraft:wither"));
        },
    );
}

/// A panicking part is contained mid-walk: the mob's tick answers, its state keeps what it had, and the level host still answers after (the lifted rows themselves are #2285's restoration, its own tests'; the item batch test proves the lifted pair end to end).
#[test]
#[ignore = "daily"]
fn a_panicking_part_leaves_the_mobs_tick_restored() {
    if !in_contact_test_process("a_panicking_part_leaves_the_mobs_tick_restored") {
        return;
    }
    reset(usize::MAX, 0, true);
    crate::mobs::world::with_prepared_built_test_world(
        &[],
        |world, registry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in [1, 2] {
                world.set(x, 64, 1, stone).unwrap();
            }
            install_walk_hooks();
        },
        |w, types| {
            let (mut mob, mut mob_base, mut mob_synced) = mob_at_move(types);
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let before = mob_base.velocity.x;
            crate::block_contact::in_level(
                crate::parallel::TickThread::mint(),
                Some("minecraft:overworld"),
                || {
                    effects_from_blocks(
                        &mut mob,
                        &mut mob_base,
                        &mut mob_synced,
                        w,
                        &mut level.level(),
                        &mut events,
                    );
                },
            );
            assert_eq!(
                CONTACTS.lock().unwrap().len(),
                2,
                "both contacts reached the fire; each panic was contained"
            );
            assert!(mob_synced.alive(), "the mob's tick answered");
            assert!(
                (mob_base.velocity.x - before).abs() < 1e-9,
                "the panicking callback's staged writes never applied"
            );
            assert!(
                level
                    .level()
                    .random()
                    .is_ok_and(|random| random.next_int_bound(2).is_ok()),
                "the level host still answers"
            );
        },
    );
}

/// Without a listening part the walk runs its vanilla moments only: nothing of the part plumbing applies, exactly what main did with no listener.
#[test]
#[ignore = "daily"]
fn a_mob_without_a_part_keeps_vanilla_behavior() {
    if !in_contact_test_process("a_mob_without_a_part_keeps_vanilla_behavior") {
        return;
    }
    reset(usize::MAX, usize::MAX, false);
    crate::mobs::world::with_prepared_built_test_world(
        &[],
        |world, registry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in [1, 2] {
                world.set(x, 64, 1, stone).unwrap();
            }
            install_walk_hooks();
        },
        |w, types| {
            let (mut mob, mut mob_base, mut mob_synced) = mob_at_move(types);
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let before = (
                mob_base.velocity.x,
                mob_synced.health(),
                mob.extra.effects.len(),
            );
            crate::block_contact::in_level(
                crate::parallel::TickThread::mint(),
                Some("minecraft:overworld"),
                || {
                    effects_from_blocks(
                        &mut mob,
                        &mut mob_base,
                        &mut mob_synced,
                        w,
                        &mut level.level(),
                        &mut events,
                    );
                },
            );
            assert_eq!(
                (
                    mob_base.velocity.x,
                    mob_synced.health(),
                    mob.extra.effects.len()
                ),
                before,
                "no writes without a part"
            );
            assert!(CONTACTS.lock().unwrap().is_empty());
            assert!(crate::block_contact::take_pending().is_empty());
        },
    );
}

/// The walk's block order on a diagonal move is vanilla's own sweep: the x cells of the move come before the z cells the box enters.
#[test]
#[ignore = "daily"]
fn a_diagonal_move_walks_blocks_in_vanillas_order() {
    if !in_contact_test_process("a_diagonal_move_walks_blocks_in_vanillas_order") {
        return;
    }
    reset(usize::MAX, usize::MAX, true);
    crate::mobs::world::with_prepared_built_test_world(
        &[],
        |world, registry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let stone = registry.default_state("minecraft:stone").unwrap();
            // A diagonal path: +x crosses [1] and [2], then +z crosses the cell ahead.
            world.set(1, 64, 1, stone).unwrap();
            world.set(2, 64, 1, stone).unwrap();
            world.set(2, 64, 2, stone).unwrap();
            install_walk_hooks();
        },
        |w, types| {
            let kind = Arc::new(types.types["minecraft:zombie"].clone());
            let mut mob = Mob::new(kind, 0.0);
            let mut mob_base = crate::mobs::living::test_base(&mob, 1, Vec3::new(2.5, 64.0, 2.5));
            mob.previous = Vec3::new(0.5, 64.0, 0.5);
            let mut mob_synced = MobSyncedWork::for_mob(&mob, None);
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            crate::block_contact::in_level(
                crate::parallel::TickThread::mint(),
                Some("minecraft:overworld"),
                || {
                    effects_from_blocks(
                        &mut mob,
                        &mut mob_base,
                        &mut mob_synced,
                        w,
                        &mut level.level(),
                        &mut events,
                    );
                },
            );
            let contacts = CONTACTS.lock().unwrap().clone();
            let x_first: Vec<_> = contacts.iter().filter(|p| p[2] == 1).collect();
            let z_last: Vec<_> = contacts.iter().filter(|p| p[2] == 2).collect();
            assert_eq!(
                x_first.len(),
                2,
                "the x cells of the move come first: {contacts:?}"
            );
            assert!(
                contacts.iter().position(|p| p[2] == 2) > contacts.iter().rposition(|p| p[2] == 1),
                "the z cell the box enters comes after the x cells: {contacts:?}"
            );
            let _ = z_last;
        },
    );
}

/// #478: a part's `AddEffect` write is `LivingEntity.addEffect` on a mob, so a second write updates the one instance instead of listing it twice. The stored modifier `addEffect` adds is covered by `effect_modifier_tests`, which read no registry.
#[test]
#[ignore = "daily"]
fn a_parts_add_effect_write_merges_into_one_instance() {
    if !in_contact_test_process("a_parts_add_effect_write_merges_into_one_instance") {
        return;
    }
    reset(usize::MAX, usize::MAX, false);
    let mut mob = Mob::new(crate::mobs::sensor_scan_tests::kind(), 0.0);
    let mut mob_base = crate::mobs::living::test_base(&mob, 1, Vec3::ZERO);
    let mut mob_synced = MobSyncedWork::for_mob(&mob, None);
    let mut level = crate::health::TestLevel::new(0);
    let wither = mod_api::__private::effect_key("minecraft:wither").expect("a resolved key");
    crate::mobs::world::with_prepared_test_world(&[], |w, _| {
        let mut events = Vec::new();
        let mut effects = mod_api::InsideEffects::default();
        effects.advance_step(0);
        effects.run_after(mod_api::InsideEffect::Freeze, move |view| {
            view.add_effect(wither, 40, 1);
        });
        effects.run_after(mod_api::InsideEffect::Freeze, move |view| {
            view.add_effect(wither, 40, 0);
        });
        let mut level_guard = level.level();
        let mut access = MobInsideAccess {
            m: &mut mob,
            base: &mut mob_base,
            synced: &mut mob_synced,
            w,
            level: &mut level_guard,
            events: &mut events,
        };
        effects.apply_and_clear(&mut access);
    });
    assert_eq!(
        mob.extra.effects,
        vec![crate::mobs::StoredEffect::new("minecraft:wither", 40, 1)]
    );
}
