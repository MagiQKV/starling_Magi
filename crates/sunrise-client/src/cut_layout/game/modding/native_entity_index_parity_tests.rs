#![cfg(test)]

use super::native_entity_refs::tests::with_game;
use std::collections::HashSet;
use sunrise_gameplay_common::game::Dim;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::creatures::{SpawnReason, SpawnSite};
use sunrise_gameplay_common::game::side_ops::world::WorldSideGameExt;
use sunrise_gameplay_common::game::test_fixtures::fixture_resident_column;

fn live_mob_ids(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    expected: usize,
) -> HashSet<u32> {
    let mut ids = Vec::new();
    ids.extend(
        lp.common
            .lv
            .bodies
            .mobs
            .iter()
            .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get()),
    );
    for dimension in [
        "minecraft:overworld",
        "minecraft:the_nether",
        "minecraft:the_end",
    ] {
        if let Some(parked) = game.server.levels.0.home_of(dimension) {
            ids.extend(
                parked
                    .common
                    .bodies
                    .mobs
                    .iter()
                    .map(|(key, _)| parked.common.store.base(key).unwrap().id.get()),
            );
        }
    }
    assert_eq!(ids.len(), expected, "no live body lost during travel");
    assert!(ids.iter().all(|&id| id != 0));
    let unique: HashSet<_> = ids.iter().copied().collect();
    assert_eq!(
        unique.len(),
        expected,
        "live runtime IDs never collide across levels"
    );
    for &id in &unique {
        assert!(
            game.side_server_resident_entity(lp, id)
                .is_some_and(|r| matches!(r.target, Target::Mob(found) if found == id))
        );
    }
    unique
}

#[test]
#[ignore = "daily"]
fn runtime_id_allocator_remains_unique_across_loaded_levels_and_real_transfer() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            game.server
                .session
                .install_fixture_root(lp.lv.save.0.root.clone());
            game.native_level_opened(lp, Dim::Overworld);
            game.native_lifecycle.world_open_ready().unwrap();
            let mut spawned = Vec::new();
            for _ in 0..3 {
                for dimension in [Dim::Overworld, Dim::Nether, Dim::End] {
                    game.set_root_dim(lp, dimension).unwrap();
                    fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                    let id = game
                        .spawn_mob(
                            lp,
                            "minecraft:cow",
                            [0.5, 80.0, 0.5],
                            true,
                            SpawnSite::Finalizing(SpawnReason::Command),
                        )
                        .unwrap();
                    assert!(
                        !spawned.contains(&id),
                        "allocation cannot reuse any still-live ID"
                    );
                    spawned.push(id);
                    live_mob_ids(game, lp, spawned.len());
                }
            }
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            let entity = game.entity(lp, spawned[0]).unwrap();
            assert!(game.entity_teleport_to_level(
                lp,
                entity,
                "minecraft:the_nether",
                [2.5, 80.0, 2.5],
                None
            ));
            let live = live_mob_ids(game, lp, spawned.len());
            for dimension in [Dim::Overworld, Dim::Nether, Dim::End] {
                game.set_root_dim(lp, dimension).unwrap();
                let id = game
                    .spawn_mob(
                        lp,
                        "minecraft:cow",
                        [4.5, 80.0, 4.5],
                        true,
                        SpawnSite::Finalizing(SpawnReason::Command),
                    )
                    .unwrap();
                assert!(
                    !live.contains(&id),
                    "post-transfer allocation cannot reuse a live ID"
                );
                spawned.push(id);
                live_mob_ids(game, lp, spawned.len());
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn cushion_get_entity_matches_vanilla_membership_oracle() {
    with_game(|game| {
        game.with_turn(|game, lp| {
        game.summon_with_nbt(lp, "minecraft:cushion", [0.5, 70.0, 0.5], "{}")
            .unwrap();
        let (key, _) = lp.common.lv.bodies.cushions.iter().next().unwrap();
        let id = lp.common.lv.store.base(key).unwrap().id.get();
        assert!(
            matches!(game.level_entity(lp, id as i32), Some(Target::Cushion(found)) if found == id)
        );
        assert!(game.level_entity(lp, 0).is_none());
        assert!(game.level_entity(lp, i32::MAX).is_none());
        game.set_root_dim(lp, Dim::Nether).unwrap();
        assert!(game.level_entity(lp, id as i32).is_none());
        game.set_root_dim(lp, Dim::Overworld).unwrap();
        let cushion = lp.common.lv.bodies.cushions.remove(key).unwrap();
        assert!(game.level_entity(lp, id as i32).is_none());
        game.set_root_dim(lp, Dim::Nether).unwrap();
        lp.common.lv.bodies.cushions.insert(key, cushion);
        assert!(
            matches!(game.level_entity(lp, id as i32), Some(Target::Cushion(found)) if found == id)
        );
        game.set_root_dim(lp, Dim::Overworld).unwrap();
        assert!(game.level_entity(lp, id as i32).is_none());
    });
    });
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
