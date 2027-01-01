use super::*;
use mod_api::{DataPackFilesEvent, EntityId, Registrar, RegistrationContext, ServerHost};
use sunrise_core::geometry::Vec3;
use sunrise_sim::mobs::{self, Mob};
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};

const TAG: &str = "sunrise:villager_secondary_poi/farmer";
struct Tags(Arc<AtomicBool>);
#[mod_api::__subscriptions]
impl Hooks for Tags {
    fn data_pack_files(&self, _: &mut dyn ServerHost, event: &mut DataPackFilesEvent<'_>) {
        let values = if self.0.load(Ordering::SeqCst) {
            r#"["minecraft:soul_sand"]"#
        } else {
            "[]"
        };
        event.files.push((
            "tags/sunrise:block/villager_secondary_poi/farmer".into(),
            format!(r#"{{"replace":true,"values":{values}}}"#).into_bytes(),
        ));
    }
}
struct Missing;
#[mod_api::__subscriptions]
impl Hooks for Missing {
    fn register(&self, registrar: &mut dyn Registrar, _: &RegistrationContext) {
        registrar.item_key("secondary_test:missing");
    }
}

fn memory(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    pair: &mut (EntityBase, Mob, mobs::MobSyncedWork),
) -> Option<Vec<[i32; 3]>> {
    let at = sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp };
    let mut world = at.mob_world_base(&[]);
    world.mob_griefing = false;
    let mut test_level = sunrise_sim::health::TestLevel::new(0);
    let mut level = test_level.level();
    let (base, mob, synced) = pair;
    for time in 0..100 {
        world.game_time = time;
        mobs::villager_brain::tick(mob, base, synced, &world, &mut level, &mut Vec::new());
    }
    mobs::villager::ext(mob)
        .unwrap()
        .brain
        .as_ref()
        .unwrap()
        .mem
        .secondary_job_site
        .value()
}

fn fixture(
    run: impl FnOnce(
        &mut sunrise_gameplay::game::ServerGame<'_>,
        &Arc<AtomicBool>,
        &mut (EntityBase, Mob, mobs::MobSyncedWork),
    ),
) {
    let enabled = Arc::new(AtomicBool::new(true));
    mod_platform::testing::with_mods(
        vec![ModEntry::new(
            "secondary_test",
            Box::new(Tags(enabled.clone())),
        )]
        .into(),
        || {
            with_game(|game| {
                let (scratch, root, mut pair) = game.with_turn(|game, lp| {
                    let scratch = tempfile::tempdir().unwrap();
                    let root = scratch.path().to_owned();
                    game.load_world(lp, request(&root)).unwrap();
                    // Explicitly erase the complete sensor box so generated terrain cannot affect the fixture.
                    let registry = game.pack.assets.registry;
                    for x in -4..=4 {
                        for z in -4..=4 {
                            let chunk = (x >> 4, z >> 4);
                            if !lp.common.lv.world.chunks.contains_key(&chunk) {
                                lp.common.lv.world.chunks.insert(
                                    chunk,
                                    Arc::new(sunrise_level::chunk::Chunk::empty(chunk.0, chunk.1)),
                                );
                            }
                            for y in 62..=66 {
                                lp.common
                                    .lv
                                    .world
                                    .set(x, y, z, registry.default_state("minecraft:air").unwrap())
                                    .unwrap();
                            }
                        }
                    }
                    for (p, id) in [
                        ([1, 63, 0], "minecraft:farmland"),
                        ([0, 63, 1], "minecraft:soul_sand"),
                    ] {
                        lp.common
                            .lv
                            .world
                            .set(p[0], p[1], p[2], registry.default_state(id).unwrap())
                            .unwrap();
                    }
                    assert!(game.run_command(lp, "reload"));
                    assert!(game.items().block_tags[TAG].contains("minecraft:soul_sand"));
                    let kind = game
                        .res
                        .mob_types()
                        .get("minecraft:villager")
                        .unwrap()
                        .clone();
                    let mut mob = Mob::new(kind, 0.0);
                    mobs::villager::set_profession(
                        &mut mob,
                        sunrise_sim::mobs::villager::profession_table(),
                        5,
                    );
                    // Keep the full brain from resetting an untraded farmer with no primary POI.
                    mob.extra.villager_level = 2;
                    let base = EntityBase::new(
                        EntityId::new(901).unwrap(),
                        mob.kind.type_key,
                        [0, 0, 0, 901],
                        Vec3::new(0.0, 64.0, 0.0),
                        DEFAULT_MAX_AIR,
                    );
                    let synced = mobs::MobSyncedWork::for_mob(&mob, None);
                    let mut pair = (base, mob, synced);
                    assert_eq!(
                        memory(game, lp, &mut pair),
                        Some(vec![[0, 63, 1], [1, 63, 0]])
                    );
                    (scratch, root, pair)
                });
                run(game, &enabled, &mut pair);
                let _ = std::fs::remove_dir_all(root);
                drop(scratch);
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn successful_reload_removes_secondary_tag_entries() {
    fixture(|game, enabled, mob| {
        game.with_turn(|game, lp| {
            enabled.store(false, Ordering::SeqCst);
            assert!(game.run_command(lp, "reload"));
            assert!(game.items().block_tags[TAG].is_empty());
            assert_eq!(memory(game, lp, mob), Some(vec![[1, 63, 0]]));
        });
    });
}

#[test]
#[ignore = "daily"]
fn failed_reload_preparation_keeps_secondary_tag_entries() {
    fixture(|game, enabled, mob| {
        game.with_turn(|game, lp| {
            enabled.store(false, Ordering::SeqCst);
            let old = game
                .server
                .world_tables
                .0
                .as_ref()
                .map(|tables| tables as *const _);
            sunrise_gameplay_common::game::api_values::install_parts(&[ModEntry::new(
                "secondary_test",
                Box::new(Missing),
            )])
            .unwrap();
            assert!(!game.run_command(lp, "reload"));
            assert_eq!(
                old,
                game.server
                    .world_tables
                    .0
                    .as_ref()
                    .map(|tables| tables as *const _)
            );
            assert!(game.items().block_tags[TAG].contains("minecraft:soul_sand"));
            assert_eq!(memory(game, lp, mob), Some(vec![[0, 63, 1], [1, 63, 0]]));
        });
    });
}
