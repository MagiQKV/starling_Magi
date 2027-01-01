//! #7158: `LevelRef::brush_block`, one brush stroke on a block from mod code (`BrushableBlockEntity.brush`).
use crate::game::native_entity_refs::tests::with_game_at;
use crate::game::{ServerGame, server_side::ServerTurn};
use mod_api::{LevelRef, PlayerRef, WorldEpoch};
use std::sync::Arc;
use sunrise_core::geometry::Direction;
use sunrise_core::prepared_test_support::{SERVER_INPUTS, WORLDGEN_INPUTS};
use sunrise_level::chunk::Chunk;
use sunrise_level::chunk::block_entity::Brushable;
use sunrise_level::containers::BlockEntity;
use sunrise_sim::entities::ItemEntity;
use sunrise_sim::store::key::EntityKey;

fn with_brush_game(test: impl FnOnce(&mut ServerGame<'_>, &mut ServerTurn)) {
    let root = crate::prepared_test_root::prepared_root(&[SERVER_INPUTS, WORLDGEN_INPUTS]);
    with_game_at(root, |game| game.with_turn(test));
}

/// Put a suspicious sand at `pos` carrying `item`, with its chunk loaded.
fn suspicious_sand(
    game: &ServerGame<'_>,
    lp: &mut ServerTurn,
    pos: [i32; 3],
    item: &str,
    count: u32,
) {
    lp.common
        .lv
        .world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let state = game
        .pack
        .assets
        .registry
        .default_state("minecraft:suspicious_sand")
        .unwrap();
    lp.common
        .lv
        .world
        .set(pos[0], pos[1], pos[2], state)
        .unwrap();
    lp.common.lv.world.block_entities.insert(
        (pos[0], pos[1], pos[2]),
        BlockEntity::Brushable(Box::new(Brushable {
            item: Some(sunrise_items::items::ItemStack::new(item, count)),
            ..Default::default()
        })),
    );
}

/// The `dusted` property of the block at `pos`, or None without one.
fn dusted(game: &ServerGame<'_>, lp: &ServerTurn, pos: [i32; 3]) -> Option<i32> {
    let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
    game.pack
        .assets
        .registry
        .state(state)
        .and_then(|s| s.properties.get("dusted"))
        .and_then(|v| v.parse().ok())
}

/// The registry name of the block at `pos`.
fn block_name(game: &ServerGame<'_>, lp: &ServerTurn, pos: [i32; 3]) -> String {
    let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
    game.pack
        .assets
        .registry
        .state(state)
        .unwrap()
        .name
        .to_string()
}

/// The dropped items that exist now, to tell later drops from them.
fn dropped_keys(lp: &ServerTurn) -> Vec<EntityKey> {
    lp.common
        .lv
        .bodies
        .items
        .iter()
        .map(|(key, _)| key)
        .collect()
}

/// Whether an item not in `seen` is dropped and satisfies `wanted`.
fn dropped_since(
    lp: &ServerTurn,
    seen: &[EntityKey],
    wanted: impl Fn(&ItemEntity) -> bool,
) -> bool {
    lp.common
        .lv
        .bodies
        .items
        .iter()
        .any(|(key, item)| !seen.contains(&key) && wanted(item))
}

/// Ten strokes a cooldown apart advance `dusted` through 1, 2 and 3, and only the tenth completes and turns the block into sand.
#[test]
#[ignore = "daily"]
fn a_brush_stroke_advances_dusted_and_only_the_tenth_completes() {
    with_brush_game(|game, lp| {
        let pos = [0, 64, 0];
        suspicious_sand(game, lp, pos, "minecraft:gold_nugget", 3);
        let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
        let mut time = game.level_data.game_time;
        for stroke in 1..=10 {
            time += 10;
            game.level_data.game_time = time;
            let completed = game.level_brush_block(lp, level, pos, Direction::Up, None, None);
            assert_eq!(completed, stroke == 10, "stroke {stroke} answered");
            let expected = match stroke {
                10 => None,
                6..=9 => Some(3),
                3..=5 => Some(2),
                _ => Some(1),
            };
            assert_eq!(dusted(game, lp, pos), expected, "stroke {stroke} dusted");
        }
        assert_eq!(block_name(game, lp, pos), "minecraft:sand");
        assert!(
            dropped_since(lp, &[], |item| &*item.stack.item == "minecraft:gold_nugget"),
            "the brushed item drops when the block completes"
        );
        assert!(
            !game.server.brushing.contains_key(&[0, 64, 0]),
            "a completed block keeps no stroke counter"
        );
    });
}

/// A stroke inside the ten-tick cooldown answers false and does not count.
#[test]
#[ignore = "daily"]
fn a_brush_stroke_inside_the_cooldown_does_not_count() {
    with_brush_game(|game, lp| {
        let pos = [0, 64, 0];
        suspicious_sand(game, lp, pos, "minecraft:gold_nugget", 1);
        let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
        game.level_data.game_time += 10;
        assert!(!game.level_brush_block(lp, level, pos, Direction::Up, None, None));
        assert_eq!(dusted(game, lp, pos), Some(1));
        // Same tick, so the second stroke is refused by `coolDownEndsAtTick`.
        assert!(!game.level_brush_block(lp, level, pos, Direction::Up, None, None));
        assert_eq!(
            dusted(game, lp, pos),
            Some(1),
            "the cooldown stroke changed nothing"
        );
        assert_eq!(
            game.server
                .brushing
                .get(&[0, 64, 0])
                .map(|brush| brush.count),
            Some(1),
            "the cooldown stroke did not count"
        );
    });
}

/// A block without a brushable block entity is left alone with no stroke counted.
#[test]
#[ignore = "daily"]
fn brushing_a_non_brushable_block_refuses_without_changing_it() {
    with_brush_game(|game, lp| {
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        lp.common.lv.world.set(5, 64, 5, stone).unwrap();
        lp.common.lv.world.modified.clear();
        let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
        let mut time = game.level_data.game_time;
        for _ in 0..12 {
            time += 10;
            game.level_data.game_time = time;
            assert!(!game.level_brush_block(lp, level, [5, 64, 5], Direction::Up, None, None));
        }
        assert_eq!(lp.common.lv.world.block(5, 64, 5), stone);
        assert!(!game.server.brushing.contains_key(&[5, 64, 5]));
        assert!(lp.common.lv.world.modified.is_empty());
    });
}

/// A stale level handle, unloaded or out-of-height position, and unknown player all refuse without counting a stroke.
#[test]
#[ignore = "daily"]
fn brushing_refuses_a_stale_level_an_unloaded_position_and_an_unknown_player() {
    with_brush_game(|game, lp| {
        let pos = [0, 64, 0];
        suspicious_sand(game, lp, pos, "minecraft:gold_nugget", 1);
        let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
        let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
        assert!(!game.level_brush_block(lp, stale, pos, Direction::Up, None, None));
        assert!(!game.level_brush_block(lp, level, [100_000, 64, 0], Direction::Up, None, None));
        assert!(!game.level_brush_block(lp, level, [0, 10_000, 0], Direction::Up, None, None));
        let stranger: PlayerRef = mod_api::__private::game::player_ref(
            WorldEpoch::new(level.epoch().get() + 1),
            mod_api::PlayerRecord::new(7).unwrap(),
            0xdead_beef,
        );
        assert!(!game.level_brush_block(lp, level, pos, Direction::Up, Some(stranger), None));
        assert_eq!(dusted(game, lp, pos), Some(0));
        assert_eq!(block_name(game, lp, pos), "minecraft:suspicious_sand");
        assert!(!game.server.brushing.contains_key(&[0, 64, 0]));
    });
}

/// A stroke inside an open transaction is refused because brush counters and dust are not journalled.
#[test]
#[ignore = "daily"]
fn a_brush_stroke_inside_an_open_transaction_is_refused() {
    use mod_api::{HostTransaction, TransactionError};
    with_brush_game(|game, lp| {
        let pos = [0, 64, 0];
        suspicious_sand(game, lp, pos, "minecraft:gold_nugget", 1);
        let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
        game.level_data.game_time += 10;
        let answered: Result<bool, TransactionError<()>> = {
            let host: &mut dyn mod_api::ServerHost = &mut game.at(lp);
            host.transaction(|host, _| {
                Ok::<bool, ()>(level.brush_block(host, pos, Direction::Up, None, None))
            })
        };
        assert!(!answered.unwrap(), "the transaction refused the stroke");
        assert_eq!(dusted(game, lp, pos), Some(0));
        assert_eq!(block_name(game, lp, pos), "minecraft:suspicious_sand");
        assert!(!game.server.brushing.contains_key(&[0, 64, 0]));
    });
}

/// Through `ServerHost`, brushing accepts a living player and detached `tool` stack, and also completes playerless with no loaded body.
#[test]
#[ignore = "daily"]
fn brushing_through_handle_accepts_a_player_and_detached_tool() {
    use sunrise_core::geometry::Vec3;
    use sunrise_sim::motion::PlayerMotion;
    with_brush_game(|game, lp| {
        let pos = [0, 64, 0];
        suspicious_sand(game, lp, pos, "minecraft:gold_nugget", 1);
        let console_body = Box::new(PlayerMotion::new(game.motion, Vec3::ZERO));
        let (level, detached, mut time) = game.with_console_body(lp, console_body, |game, lp| {
            crate::game::native_entity_refs::tests::bind_local_player(game, lp, 20, 123);
            let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
            let player = game.server_player(lp, 123).unwrap();
            let brush_key = mod_api::__private::item_key("minecraft:brush").unwrap();
            // Count 2 exceeds brush's resident stack limit of 1, proving detached `#[read_stack]`.
            let detached = mod_api::ItemStack::new(brush_key, 2).unwrap();
            let mut time = game.level_data.game_time;
            for stroke in 1..=10 {
                time += 10;
                game.level_data.game_time = time;
                let done = level.brush_block(
                    &mut game.at(lp),
                    pos,
                    Direction::Up,
                    Some(player),
                    Some(&detached),
                );
                assert_eq!(done, stroke == 10, "player stroke {stroke}");
            }
            assert_eq!(block_name(game, lp, pos), "minecraft:sand");
            (level, detached, time)
        });

        // Playerless brush with no loaded player body also completes cleanly.
        let pos2 = [2, 64, 0];
        suspicious_sand(game, lp, pos2, "minecraft:gold_nugget", 1);
        for stroke in 1..=10 {
            time += 10;
            game.level_data.game_time = time;
            let done =
                level.brush_block(&mut game.at(lp), pos2, Direction::Up, None, Some(&detached));
            assert_eq!(done, stroke == 10, "playerless stroke {stroke}");
        }
        assert_eq!(block_name(game, lp, pos2), "minecraft:sand");
    });
}

/// Put a suspicious sand at `pos` backed by loot table `table`, with its chunk loaded.
fn suspicious_sand_loot(game: &ServerGame<'_>, lp: &mut ServerTurn, pos: [i32; 3], table: &str) {
    lp.common
        .lv
        .world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let state = game
        .pack
        .assets
        .registry
        .default_state("minecraft:suspicious_sand")
        .unwrap();
    lp.common
        .lv
        .world
        .set(pos[0], pos[1], pos[2], state)
        .unwrap();
    lp.common.lv.world.block_entities.insert(
        (pos[0], pos[1], pos[2]),
        BlockEntity::Brushable(Box::new(Brushable {
            loot_table: Some(sunrise_core::nbt::Tag::String(table.into())),
            ..Default::default()
        })),
    );
}

fn api_brush_with_stage(stage: &str) -> mod_api::ItemStack {
    use sunrise_core::nbt::{JavaString, Tag};
    let brush_key = mod_api::__private::item_key("minecraft:brush").unwrap();
    let mut stack = mod_api::ItemStack::new(brush_key, 1).unwrap();
    stack
        .set_components(
            [(
                JavaString::from("minecraft:custom_data"),
                Tag::compound([("stage", Tag::String(stage.into()))]),
            )]
            .into_iter()
            .collect(),
        )
        .unwrap();
    stack
}

fn custom_stage(tag: Option<&sunrise_core::nbt::Tag>) -> Option<String> {
    match tag {
        Some(sunrise_core::nbt::Tag::Compound(map)) => match map.get(&"stage".into()) {
            Some(sunrise_core::nbt::Tag::String(stage)) => Some(stage.to_string_lossy()),
            _ => None,
        },
        _ => None,
    }
}

fn engine_stack_stage(stack: &sunrise_items::items::ItemStack) -> Option<String> {
    custom_stage(stack.data().and_then(|d| d.other("minecraft:custom_data")))
}

fn api_stack_stage(stack: &mod_api::ItemStack) -> Option<String> {
    custom_stage(
        stack
            .components()
            .and_then(|c| c.as_nbt().get(&"minecraft:custom_data".into())),
    )
}

/// Ordinary brushing reads the live held slot after `living_entity_use_item_tick`, whereas `LevelRef::brush_block` uses its explicit tool and refuses re-entrant strokes during `loot_drops`.
#[test]
#[ignore = "daily"]
fn ordinary_brushing_reads_live_slot_after_use_item_tick_while_handle_uses_explicit_tool() {
    use mod_api::{
        Flow, Hand, Hooks, HostSide, LivingEntityUseItemTickEvent, LootDropsEvent, ModEntry, Mods,
    };
    use std::sync::Mutex;
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay_common::game::Hit;
    use sunrise_sim::motion::PlayerMotion;

    type DropToolLog = Arc<Mutex<Vec<([i32; 3], Option<String>)>>>;

    struct BrushHookMod {
        drop_tools: DropToolLog,
    }

    #[mod_api::__subscriptions]
    impl Hooks for BrushHookMod {
        fn living_entity_use_item_tick(
            &self,
            host: HostSide,
            event: &mut LivingEntityUseItemTickEvent<'_>,
        ) -> Flow {
            if let HostSide::Server(host) = host {
                // Mutate held brush components on stroke 1 (`duration == 196`) and stroke 10 (`duration == 106`) while keeping use active.
                let next_stage = match event.duration {
                    196 => Some("after_tick"),
                    106 => Some("after_complete_tick"),
                    _ => None,
                };
                if let Some(stage) = next_stage {
                    let id = u32::try_from(event.entity.expect("player entity id")).unwrap();
                    let entity = host.entity(id).unwrap();
                    let living = host.living(entity).unwrap();
                    let updated = api_brush_with_stage(stage);
                    assert!(
                        living
                            .set_hand_item(host, event.hand, Some(updated))
                            .unwrap()
                    );
                }
            }
            Flow::Continue
        }

        fn loot_drops(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut LootDropsEvent<'_, '_>,
        ) {
            if let Some((pos, _)) = event.context.block {
                let stage = event.context.tool.and_then(api_stack_stage);
                self.drop_tools.lock().unwrap().push((pos, stage));
                let level = host.level("minecraft:overworld").unwrap();
                assert!(
                    !level.brush_block(host, pos, Direction::Up, None, None),
                    "re-entrant brush stroke during completion loot_drops must be refused"
                );
            }
        }
    }

    let drop_tools: DropToolLog = Arc::new(Mutex::new(Vec::new()));
    let mods: Mods = vec![ModEntry::new(
        "brush_hook",
        Box::new(BrushHookMod {
            drop_tools: drop_tools.clone(),
        }),
    )]
    .into();

    mod_platform::testing::with_mods(mods, || {
        with_brush_game(|game, lp| {
            let files = [(
                "loot_table/test:brush_tool_stage".into(),
                vec![
                    br#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:gold_nugget","modifier":{"type":"minecraft:copy_components","source":"tool","include":["minecraft:custom_data"]}}]}]}"#
                        .to_vec(),
                ],
            )];
            game.install_test_loot_overlay(&files).unwrap();

            let console_body = Box::new(PlayerMotion::new(game.motion, Vec3::ZERO));
            game.with_console_body(lp, console_body, |game, lp| {
                crate::game::native_entity_refs::tests::bind_local_player(game, lp, 20, 123);
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let player = game.server_player(lp, 123).unwrap();
                let body = game.player_body(lp, player).unwrap();
                let living = game.living(lp, body.entity()).unwrap();

                // 1. Ordinary brushing mutates held components during `living_entity_use_item_tick` on strokes 1 and 10.
                let pos1 = [0, 64, 0];
                suspicious_sand_loot(game, lp, pos1, "test:brush_tool_stage");
                assert!(
                    living
                        .set_hand_item(
                            &mut game.at(lp),
                            Hand::Main,
                            Some(api_brush_with_stage("before"))
                        )
                        .unwrap()
                );
                game.server_set_acting_use(lp, true);
                game.server.forced_hit = Some(Hit {
                    pos: pos1,
                    face: [0, 1, 0],
                    point: [0.5, 65.0, 0.5],
                    inside: false,
                });
                game.level_data.game_time = 100;
                assert!(game.living_start_using_item(lp, living, Hand::Main));

                for _ in 0..=4 {
                    game.level_data.game_time += 1;
                    game.tick_using_server(lp);
                }
                assert!(
                    lp.common.pl.using.is_some(),
                    "component mutation during use_item_tick keeps brushing active"
                );
                assert_eq!(dusted(game, lp, pos1), Some(1));
                let unpacked = match lp
                    .common
                    .lv
                    .world
                    .block_entities
                    .get(&(pos1[0], pos1[1], pos1[2]))
                {
                    Some(BlockEntity::Brushable(b)) => {
                        assert!(b.loot_table.is_none(), "stroke 1 unpacked the loot table");
                        b.item.as_ref().expect("stroke 1 populated the item")
                    }
                    _ => panic!("brushable block entity missing after stroke 1"),
                };
                assert_eq!(&*unpacked.item, "minecraft:gold_nugget");
                assert_eq!(
                    engine_stack_stage(unpacked).as_deref(),
                    Some("after_tick"),
                    "ordinary brushing loot roll must see post-hook held components"
                );

                for _ in 5..=94 {
                    game.level_data.game_time += 1;
                    game.tick_using_server(lp);
                }
                assert_eq!(block_name(game, lp, pos1), "minecraft:sand");
                assert!(
                    !game.server.brushing.contains_key(&pos1),
                    "re-entrant completion stroke must not leave a counter behind"
                );
                assert!(
                    dropped_since(lp, &[], |drop| {
                        &*drop.stack.item == "minecraft:gold_nugget"
                            && engine_stack_stage(&drop.stack).as_deref() == Some("after_tick")
                    }),
                    "completed brush drops the post-hook rolled item"
                );
                assert_eq!(
                    drop_tools.lock().unwrap().as_slice(),
                    &[(pos1, Some("after_complete_tick".to_owned()))],
                    "ordinary brushing completion drops must also see post-hook held components"
                );

                game.server.forced_hit = None;
                game.server_set_acting_use(lp, false);
                game.stop_active_item_use(lp);

                // 2. `LevelRef::brush_block` preserves the explicit tool (or `None`) instead of reading the held slot.
                assert!(
                    living
                        .set_hand_item(
                            &mut game.at(lp),
                            Hand::Main,
                            Some(api_brush_with_stage("held"))
                        )
                        .unwrap()
                );
                let pos2 = [2, 64, 0];
                suspicious_sand_loot(game, lp, pos2, "test:brush_tool_stage");
                let explicit_tool = api_brush_with_stage("explicit");
                let seen = dropped_keys(lp);
                drop_tools.lock().unwrap().clear();
                let mut time = game.level_data.game_time;
                for stroke in 1..=10 {
                    time += 10;
                    game.level_data.game_time = time;
                    let done = level.brush_block(
                        &mut game.at(lp),
                        pos2,
                        Direction::Up,
                        Some(player),
                        Some(&explicit_tool),
                    );
                    assert_eq!(done, stroke == 10, "explicit tool stroke {stroke}");
                }
                assert_eq!(block_name(game, lp, pos2), "minecraft:sand");
                assert!(
                    !game.server.brushing.contains_key(&pos2),
                    "re-entrant completion stroke must not leave a counter behind"
                );
                assert!(
                    dropped_since(lp, &seen, |drop| {
                        &*drop.stack.item == "minecraft:gold_nugget"
                            && engine_stack_stage(&drop.stack).as_deref() == Some("explicit")
                    }),
                    "LevelRef::brush_block must roll loot with its explicit tool, not the held slot"
                );
                assert_eq!(
                    drop_tools.lock().unwrap().as_slice(),
                    &[(pos2, Some("explicit".to_owned()))],
                    "LevelRef::brush_block completion drops must pass the explicit tool"
                );

                // Explicit `None` means an empty hand even while the player holds a tagged brush.
                let pos3 = [4, 64, 0];
                suspicious_sand_loot(game, lp, pos3, "test:brush_tool_stage");
                let seen = dropped_keys(lp);
                drop_tools.lock().unwrap().clear();
                for stroke in 1..=10 {
                    time += 10;
                    game.level_data.game_time = time;
                    let done = level.brush_block(
                        &mut game.at(lp),
                        pos3,
                        Direction::Up,
                        Some(player),
                        None,
                    );
                    assert_eq!(done, stroke == 10, "empty hand stroke {stroke}");
                }
                assert_eq!(block_name(game, lp, pos3), "minecraft:sand");
                assert!(
                    dropped_since(lp, &seen, |drop| {
                        &*drop.stack.item == "minecraft:gold_nugget"
                            && engine_stack_stage(&drop.stack).is_none()
                    }),
                    "LevelRef::brush_block with tool None must not read the player's held slot"
                );
                assert_eq!(
                    drop_tools.lock().unwrap().as_slice(),
                    &[(pos3, None)],
                    "LevelRef::brush_block with tool None passes None to loot_drops"
                );
            });
        });
    });
}

use sunrise_gameplay_common::game::SideGame as _;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
