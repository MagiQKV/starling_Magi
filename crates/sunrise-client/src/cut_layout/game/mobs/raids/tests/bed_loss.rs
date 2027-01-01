//! Real Game raid creation/wave dispatch with a loaded claimed-bed precondition.
use crate::game::{Options, Progress, Settings, load_resources};
use mod_api::{Authority, EntityId, LevelReadError, LevelRef, WorldEpoch};
use std::sync::Arc;
use sunrise_core::{geometry::Vec3, position::ChunkPos};
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_level::chunk::Chunk;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};
use sunrise_sim::{
    mobs::{Mob, MobSyncedWork},
    raid::Status,
};

#[test]
#[ignore = "daily"]
fn admitted_raid_loses_removed_loaded_bed_without_erasing_memory() {
    let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role =
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = sunrise_gameplay::game::ServerGame::new(
        &loaded.resources,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    game.with_turn(|game, lp| {
        game.server.session.install_fixture_root(
            std::path::PathBuf::from(std::env::var_os("SUNRISE_HOME").unwrap())
                .join("raid-unit-world"),
        );
        for x in -5..5 {
            for z in -5..5 {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((x, z), Arc::new(Chunk::empty(x, z)));
                lp.common
                    .lv
                    .block_ticks
                    .add_empty_chunk(ChunkPos::new(x, z))
                    .unwrap();
            }
        }
        let registry = game.pack.assets.registry;
        let air = registry.default_state("minecraft:air").unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();
        for x in -63..=63 {
            for z in -63..=63 {
                lp.common.lv.world.set(x, 199, z, stone).unwrap();
            }
        }
        let foot = registry.default_state("minecraft:white_bed").unwrap();
        let mut head_state = registry.state(foot).unwrap().clone();
        head_state.properties.insert("part".into(), "head".into());
        let head = registry.id(&head_state).unwrap();
        lp.common.lv.world.set(2, 200, 2, foot).unwrap();
        lp.common.lv.world.set(2, 200, 1, head).unwrap();
        game.native_lifecycle
            .begin_open(Some(Authority::IntegratedServer));
        let level = game.level_ref(
            game.native_lifecycle.epoch().unwrap(),
            lp.common.lv.dim().key(),
        );
        let bed = [2, 200, 1];
        assert_eq!(
            level.is_village(
                &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                bed
            ),
            Ok(false)
        );
        assert_eq!(
            LevelRef::new(WorldEpoch::new(0), lp.common.lv.dim().key()).is_village(
                &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                bed
            ),
            Err(LevelReadError::Stale)
        );
        let kind = game
            .res
            .mob_types()
            .get("minecraft:villager")
            .unwrap()
            .clone();
        let mut villager = Mob::new(kind, 0.0);
        let mut synced = MobSyncedWork::for_mob(&villager, Some(game.world_variants()));
        synced.set_no_ai(true);
        // The full Game/Java fixture proves real AI acquisition; this unit starts
        // from that claimed-bed state and exercises production raid/wave dispatch.
        villager.extra.bed = Some([2, 200, 1]);
        let base = EntityBase::new(
            EntityId::new(162).unwrap(),
            villager.kind.type_key,
            [0, 0, 0, 162],
            Vec3::new(3.5, 200.0, 2.5),
            DEFAULT_MAX_AIR,
        );
        let villager_key =
            game.admit_new_mob_with_synced(lp, base, ColdBase::new(), villager, &synced);
        assert_eq!(
            level.is_village(
                &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                bed
            ),
            Ok(true)
        );
        assert_eq!(
            level.is_village(
                &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                [18, 200, 1]
            ),
            Ok(true)
        );
        assert_eq!(
            level.is_village(
                &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                [34, 200, 1]
            ),
            Ok(false)
        );
        assert!(game.raid_command_create(lp, [8, 200, 8], 1));
        let id = lp.lv.raiding.raids.ids()[0];
        for _ in 0..400 {
            game.level_data.game_time += 1;
            game.tick_raids(lp);
            if lp.lv.raiding.raids.get(id).unwrap().groups_spawned == 1 {
                break;
            }
        }
        let raid = lp.lv.raiding.raids.get(id).unwrap();
        assert!(raid.started);
        assert_eq!(raid.groups_spawned, 1, "real first wave must be admitted");
        assert!(
            game.raid_members(lp, id).next().is_some(),
            "real wave members required"
        );
        for _ in 0..20 {
            game.tick_raids(lp);
        }
        assert_eq!(lp.lv.raiding.raids.get(id).unwrap().status, Status::Ongoing);
        // Unavailable claims remain unknown rather than becoming known air.
        let chunk = lp.common.lv.world.chunks.remove(&(0, 0)).unwrap();
        assert!(sunrise_gameplay::game::ServerGame::is_village(
            &game.village_centers(lp),
            [2, 200, 1]
        ));
        assert_eq!(
            level.is_village(
                &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                bed
            ),
            Err(LevelReadError::Unavailable)
        );
        assert!(!lp.common.lv.world.chunks.contains_key(&(0, 0)));
        lp.common.lv.world.chunks.insert((0, 0), chunk);
        game.level_set(lp, [2, 200, 1], air).unwrap();
        game.level_set(lp, [2, 200, 2], air).unwrap();
        assert_eq!(lp.common.lv.world.block(2, 200, 1), air);
        assert_eq!(lp.common.lv.world.block(2, 200, 2), air);
        game.tick_raids(lp);
        assert_eq!(
            level.is_village(
                &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                bed
            ),
            Ok(false)
        );
        assert_eq!(lp.lv.raiding.raids.get(id).unwrap().status, Status::Loss);
        assert_eq!(
            lp.common
                .lv
                .bodies
                .mobs
                .get(villager_key)
                .unwrap()
                .extra
                .bed,
            Some([2, 200, 1])
        );
    });
}
