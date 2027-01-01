use mod_api::__private::{HookPanicReport, take_hook_panics};
use mod_api::EntityId;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use sunrise_core::geometry::Vec3;
use sunrise_core::random::{LegacyRandom, RandomSource};
use sunrise_gameplay::game::creatures::mob_dispatch_panic_tests::Case;
use sunrise_gameplay::game::creatures::mob_dispatch_panic_tests::LEVEL_VALUE;
use sunrise_gameplay::game::creatures::mob_dispatch_panic_tests::PanicOnDespawn;
use sunrise_gameplay::game::creatures::mob_dispatch_panic_tests::assert_resident_mobs;
use sunrise_gameplay::game::server_side::ServerTurn;
use sunrise_gameplay_common::game::Dim;
use sunrise_level::chunk::Chunk;
use sunrise_mod_runtime::attachments::Holder;
use sunrise_sim::mobs::{Mob, mob_synced_ref};
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::key::EntityKey;
use {
    sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases,
    sunrise_gameplay::game::native_entity_refs::tests::with_game,
};

fn entity_key(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

#[test]
#[ignore = "daily"]
fn mob_despawn_listener_panic_preserves_owned_rows_and_lent_random() {
    const CHILD: &str = "SUNRISE_MOB_DESPAWN_PANIC_CHILD";
    if run_fresh_cases(
        "cut_layout::game::server_side::creatures_server::mob_dispatch_panic_tests::mob_despawn_listener_panic_preserves_owned_rows_and_lent_random",
        CHILD,
        &[
            "first-overworld",
            "first-nether",
            "later-overworld",
            "later-nether",
            "pending_death-overworld",
            "pending_death-nether",
            "unloaded_row-overworld",
            "unloaded_row-nether",
            "normal-overworld",
            "normal-nether",
            "normal_removal-overworld",
            "normal_removal-nether",
        ],
    ) {
        return;
    }
    let scenario = std::env::var(CHILD).unwrap();
    let (case, dimension) = scenario.split_once('-').unwrap();
    let case = match case {
        "first" => Case::First,
        "later" => Case::Later,
        "pending_death" => Case::PendingDeath,
        "unloaded_row" => Case::UnloadedRow,
        "normal" => Case::Normal,
        "normal_removal" => Case::NormalRemoval,
        _ => panic!("unknown mob despawn case {scenario}"),
    };
    let dimension = match dimension {
        "overworld" => Dim::Overworld,
        "nether" => Dim::Nether,
        _ => panic!("unknown mob despawn dimension {scenario}"),
    };
    let at = match case {
        Case::First | Case::UnloadedRow => Some(1),
        Case::Later | Case::PendingDeath => Some(2),
        Case::Normal | Case::NormalRemoval => None,
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let mods = vec![mod_api::ModEntry::new(
        "panic-on-mob-despawn",
        Box::new(PanicOnDespawn {
            calls: calls.clone(),
            at,
            force_allow: case == Case::NormalRemoval,
        }),
    )]
    .into();
    let root = tempfile::tempdir().unwrap();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.server.session.install_fixture_root(root.path());
                game.set_root_dim(lp, dimension).unwrap();
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                assert!(
                    game.entity_ticking_area(lp)(1, 0),
                    "fixture chunk is not entity-ticking"
                );
                if case == Case::UnloadedRow {
                    assert!(
                        !lp.common.lv.world.loaded(33, 0),
                        "fixture zombie is not unloaded"
                    );
                }
                let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                for id in [71, 72, 73, 74] {
                    let unloaded = id == 71 && case == Case::UnloadedRow;
                    let kind = if unloaded {
                        game.res
                            .mob_types()
                            .get("minecraft:zombie")
                            .unwrap()
                            .clone()
                    } else {
                        pig.clone()
                    };
                    let x = if unloaded { 33.0 } else { f64::from(id - 70) };
                    let mob = Mob::new(kind, 0.0);
                    let base = EntityBase::new(
                        EntityId::new(id).unwrap(),
                        mob.kind.type_key,
                        [0, 0, 0, id as i32],
                        Vec3::new(x, 80.0, 0.5),
                        DEFAULT_MAX_AIR,
                    );
                    let key = game.admit_new_mob(lp, base, ColdBase::new(), mob);
                    game.with_mob_turn(lp, key, |t| {
                        t.synced.set_no_ai(true);
                        if id == 71 && case == Case::PendingDeath {
                            // Alive at the initial death sweep; the base tick's burn kills it before listener 2.
                            t.synced.set_health(0.5);
                            t.base.fire_ticks = 20;
                        }
                        if id == 74 {
                            // A notified corpse is a valid retained death marker, unlike an orphan ID.
                            t.synced.set_health(0.0);
                        }
                    });
                    if id == 74 {
                        lp.common.lv.bodies.ensure_living_mut(key).died = true;
                    }
                }
                let joined: Vec<u32> = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .iter()
                    .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
                    .collect();
                let expected: &[u32] = match case {
                    Case::UnloadedRow => &joined[1..],
                    Case::NormalRemoval => &[],
                    _ => &joined,
                };
                LEVEL_VALUE
                    .set(&mut lp.common.lv.world.attachments, Holder::Level, 42)
                    .unwrap();
                lp.common.lv.world.attachment_syncs.insert(Holder::Level);
                let expected_syncs = lp.common.lv.world.attachment_syncs.clone();
                lp.common.lv.world.path_writes = Some(Vec::new());
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                lp.common.lv.world.set(4, 80, 4, stone).unwrap();
                assert_eq!(lp.common.lv.world.path_writes.as_ref().unwrap().len(), 1);
                *lp.common.lv.world.random.get_mut() =
                    sunrise_core::random::LevelRandom::for_level(LegacyRandom::new(0x5eed));
                let expected_draw = lp.common.lv.world.random.get().clone().next_long();
                game.tick_creature_entities(lp).unwrap();
                let first_pass_calls = calls.load(Ordering::SeqCst);
                assert_eq!(first_pass_calls, at.unwrap_or(joined.len()));
                let reports = take_hook_panics();
                if at.is_some() {
                    assert_eq!(
                        reports,
                        [HookPanicReport {
                            mod_id: "panic-on-mob-despawn",
                            hook: "mob_despawn",
                        }]
                    );
                } else {
                    assert!(reports.is_empty());
                }
                assert_eq!(
                    lp.common.lv.world.path_writes,
                    Some(Vec::new()),
                    "the first pass did not consume collision writes"
                );
                let is_died = |lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32| {
                    entity_key(lp, id)
                        .and_then(|k| lp.common.lv.bodies.living(k))
                        .is_some_and(|c| c.died)
                };
                assert_eq!(is_died(lp, 71), case == Case::PendingDeath);
                assert_eq!(
                    is_died(lp, 74),
                    case != Case::NormalRemoval,
                    "prior death notification was forgotten or a removed corpse retained"
                );
                assert_eq!(
                    LEVEL_VALUE
                        .get_existing(&mut lp.common.lv.world.attachments, Holder::Level)
                        .unwrap(),
                    Some(42)
                );
                assert_eq!(
                    lp.common.lv.world.attachment_syncs, expected_syncs,
                    "pending attachment syncs were lost"
                );
                if case != Case::PendingDeath {
                    assert_eq!(
                        lp.common.lv.world.random.get().clone().next_long(),
                        expected_draw,
                        "lent world random was lost"
                    );
                }
                if case == Case::PendingDeath {
                    assert!(
                        !mob_synced_ref(&lp.common.lv.store, entity_key(lp, 71).unwrap())
                            .unwrap()
                            .alive(),
                        "real burning death was not reached"
                    );
                    assert!(
                        lp.lv
                            .was_ticked(&lp.common.lv.bodies, entity_key(lp, 71).unwrap()),
                        "prior real tick was lost"
                    );
                }
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .iter()
                        .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
                        .collect::<Vec<_>>(),
                    expected,
                    "mob listener lost or reordered original rows"
                );
                assert_resident_mobs(lp, expected);
                game.tick_creature_entities(lp).unwrap();
                if at.is_some() {
                    assert_eq!(calls.load(Ordering::SeqCst), first_pass_calls);
                }
                assert!(take_hook_panics().is_empty());
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .iter()
                        .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
                        .collect::<Vec<_>>(),
                    expected,
                    "failed listener answer leaked into the next despawn check"
                );
                assert_resident_mobs(lp, expected);
            });
        });
    });
}
