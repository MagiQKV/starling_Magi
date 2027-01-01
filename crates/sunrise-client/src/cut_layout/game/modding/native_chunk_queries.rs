#![cfg(test)]

#[cfg(test)]
mod tests {
    use mod_api::{Authority, ChunkRef, DimensionKey, LevelRef};
    use sunrise_gameplay::game::native_entity_refs::tests::with_game;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;

    /// #2906: the sections whose palette may hold a block, by section Y from the bottom, with a
    /// section whose only such block was replaced still named (`maybeHas` keeps the entry),
    /// none for a block no palette holds, and None where no chunk is loaded or on a client.
    #[test]
    #[ignore = "daily"]
    fn sections_with_a_block_follow_the_palettes() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let key = |name: &str| mod_api::__private::block_key(name).unwrap();
                let (ore, emerald) = (key("minecraft:diamond_ore"), key("minecraft:emerald_ore"));
                let id = |block| {
                    sunrise_gameplay_common::game::api_values::default_state(block)
                        .unwrap()
                        .0
                };
                let mut column = sunrise_level::chunk::Chunk::empty(3, 4);
                // The vanilla column starts at Y -64: section index 2 is section Y -2, 5 is 1.
                std::sync::Arc::make_mut(&mut column.sections[2]).set(0, id(ore));
                let replaced = std::sync::Arc::make_mut(&mut column.sections[5]);
                replaced.set(100, id(ore));
                replaced.set(100, 0);
                assert_eq!(replaced.get(100), 0);
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((3, 4), std::sync::Arc::new(column));
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let chunk = level
                    .chunk_ref(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [3, 4],
                    )
                    .unwrap();
                assert_eq!(
                    chunk.sections_with_block(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        ore
                    ),
                    Some(vec![-2, 1])
                );
                assert_eq!(
                    chunk.sections_with_block(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        emerald
                    ),
                    Some(vec![])
                );
                let unloaded = level
                    .chunk_ref(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [90_000, 90_000],
                    )
                    .unwrap();
                assert_eq!(
                    unloaded.sections_with_block(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        ore
                    ),
                    None
                );
                game.options.execution_role =
                    sunrise_gameplay_common::game::execution_role::ExecutionRole::Client;
                assert_eq!(
                    chunk.sections_with_block(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        ore
                    ),
                    None
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn slime_queries_work_without_loading_and_refuse_stale_handles() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.level.seed = 0;
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let before = lp.common.lv.world.chunks.len();
                let far = (100_000, -100_000);
                assert!(!lp.common.lv.world.chunks.contains_key(&far));
                // Independent Java LCG calculation for seed 0: the first nextInt(10)
                // draws are 7, 1 and 0 respectively. Int terms wrap before widening;
                // the 48-bit LCG uses multiplier 0x5deece66d and addend 11.
                for (pos, expected) in [
                    ([0, 0], false),
                    ([-17, 29], false),
                    ([100_000, -100_000], true),
                ] {
                    let chunk = level
                        .chunk_ref(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            pos,
                        )
                        .unwrap();
                    assert_eq!(
                        chunk.is_slime_chunk(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some(expected)
                    );
                    assert_eq!(
                        chunk.is_slime_chunk(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some(expected)
                    );
                }
                assert_eq!(lp.common.lv.world.chunks.len(), before);
                assert!(!lp.common.lv.world.chunks.contains_key(&far));
                let invalid = ChunkRef::new(level, [i32::MAX, 0]);
                assert_eq!(
                    invalid.is_slime_chunk(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                let unopened = LevelRef::new(level.epoch(), DimensionKey::NETHER);
                assert_eq!(
                    ChunkRef::new(unopened, [0, 0]).is_slime_chunk(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    None
                );
                game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                    .unwrap();
                let nether = game.level(lp, "minecraft:the_nether").unwrap();
                game.level.seed = 0;
                let parked = ChunkRef::new(level, [-17, 29]);
                assert_eq!(
                    parked.is_slime_chunk(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(false)
                );
                let active = ChunkRef::new(nether, [100_000, -100_000]);
                assert!(!lp.common.lv.world.chunks.contains_key(&far));
                assert_eq!(
                    active.is_slime_chunk(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(true)
                );
                assert!(!lp.common.lv.world.chunks.contains_key(&far));
                // These handles are still current: refusal must be due to client role.
                game.options.execution_role =
                    sunrise_gameplay_common::game::execution_role::ExecutionRole::Client;
                assert_eq!(
                    active.is_slime_chunk(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert_eq!(
                    parked.is_slime_chunk(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                game.options.execution_role =
                    sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
                game.native_lifecycle
                    .begin_open(Some(Authority::IntegratedServer));
                assert_eq!(
                    ChunkRef::new(level, [0, 0]).is_slime_chunk(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    None
                );
                assert_eq!(
                    active.is_slime_chunk(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
            });
        });
    }
}
