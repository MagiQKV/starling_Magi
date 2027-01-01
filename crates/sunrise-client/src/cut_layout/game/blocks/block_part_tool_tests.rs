//! A block's parts decide what a tool makes of it (`tool_modified_state`); whether a player
//! breaking it destroyed it (`on_destroyed_by_player`) is in `player_destroy_tests.rs`.
use mod_api::{BlockHit, Hand};
use std::sync::Arc;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use {sunrise_gameplay::game::native_guest_turn_tests, sunrise_gameplay_common::game::Hit};

fn hit_on(pos: [i32; 3]) -> Hit {
    Hit {
        pos,
        face: [0, 1, 0],
        point: [f64::from(pos[0]) + 0.5, f64::from(pos[1]) + 1.0, 0.5],
        inside: false,
    }
}

#[test]
#[ignore = "daily"]
fn a_block_part_allows_replaces_or_denies_a_tool_action_and_a_preview_changes_nothing() {
    use sunrise_gameplay_common::game::api_values::TryIntoApi;

    // The fixture's parts: an axe on an oak log makes a stripped spruce log, a birch log and a
    // campfire are left alone, and glass strips to a stripped oak log.
    mod_platform::__private::part_tests::tool_modified_state_game_thread();
    native_guest_turn_tests::with_guests(|game| {
        game.with_turn(|game, lp| {
        lp.common.lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let registry = game.pack.assets.registry;
        let state = |name: &str| registry.default_state(name).unwrap();
        let axe = ItemStack::new("minecraft:iron_axe", 1);
        let value = Some(axe.clone());
        let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
        game.server.players.get_mut(key).unwrap().common.inventory[0] = value;
        let player = game.player(lp, 12).unwrap();
        let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
        // (block, what the axe makes of it, None for nothing, and whether a part answers)
        let cases = [
            // Replaced: vanilla strips an oak log to a stripped oak log; the part says spruce.
            (
                "minecraft:oak_log",
                Some("minecraft:stripped_spruce_log"),
                true,
            ),
            // Denied: vanilla strips a birch log; the part refuses.
            ("minecraft:birch_log", None, true),
            // Allowed: vanilla does nothing to glass; the part lets the axe strip it.
            ("minecraft:glass", Some("minecraft:stripped_oak_log"), true),
            // No part: vanilla's own table, both ways.
            (
                "minecraft:acacia_log",
                Some("minecraft:stripped_acacia_log"),
                false,
            ),
            ("minecraft:stone", None, false),
        ];
        for (index, (block, made, part)) in cases.into_iter().enumerate() {
            let pos = [2 * index as i32, 64, 0];
            lp.common.lv
                .world
                .set(pos[0], pos[1], pos[2], state(block))
                .unwrap();
            let at = |_game: &sunrise_gameplay::game::ServerGame<'_>, lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                lp.common.lv.world.block(pos[0], pos[1], pos[2])
            };
            // The preview answers as the action will, and changes nothing.
            let native = BlockHit::new(hit_on(pos).point, [0, 1, 0], false);
            let preview = level.block_transform(
                &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                player,
                Hand::Main,
                &axe.try_into_api().unwrap(),
                pos,
                native,
            );
            assert_eq!(
                preview.map(|p| p.state),
                made.map(|name| state(name).try_into_api().unwrap()),
                "{block}: preview"
            );
            assert_eq!(at(game, lp), state(block), "{block}: the preview wrote");
            assert_eq!(
                mod_platform::__private::part_tests::take_tool_simulations(),
                if part { vec![true] } else { vec![] },
                "{block}: the part hears the simulation"
            );
            // The action does it.
            game.as_player(lp, 12, |game, lp| {
                assert_eq!(
                    game.use_block_transformer(lp, &axe, &hit_on(pos)).unwrap(),
                    made.is_some(),
                    "{block}: acted"
                );
            })
            .unwrap();
            assert_eq!(at(game, lp), state(made.unwrap_or(block)), "{block}: result");
            assert_eq!(
                mod_platform::__private::part_tests::take_tool_simulations(),
                if part { vec![false] } else { vec![] },
                "{block}: the part hears the real action"
            );
        }

        // Vetoed rotated candidate: a `minecraft:rotated` axe provider draws once
        // (`next_int_bound(6)`) from the level random before the birch-log part cancels the
        // action; no block changes, and that exact draw must remain consumed.
        use serde_json::json;
        use sunrise_core::random::RandomSource as _;
        use sunrise_sim::block_transform::Transformers;
        let rotated_axe = json!([
            {
                "block_state_provider": {
                    "type": "minecraft:rotated",
                    "state": {
                        "type": "minecraft:rule_based",
                        "rules": [{
                            "if_true": {
                                "type": "minecraft:matching_blocks",
                                "blocks": "minecraft:birch_log"
                            },
                            "then": { "id": "minecraft:stripped_birch_log" }
                        }]
                    }
                },
                "sound": "minecraft:item.axe.strip"
            }
        ]);
        let previous_transformers = game.common.res.transformers();
        let transformers =
            Transformers::build([("minecraft:axe", &rotated_axe)], registry).unwrap();
        game.common.res.set_transformers(Arc::new(transformers));
        let birch_pos = [2, 64, 0];
        let mut expected = lp.common.lv.world.random.get().clone();
        expected.next_int_bound(6).unwrap();
        let acted = game.as_player(lp, 12, |game, lp| {
            game.use_block_transformer(lp, &axe, &hit_on(birch_pos))
                .unwrap()
        });
        game.common.res.set_transformers(previous_transformers);
        assert!(!acted.unwrap(), "birch_log rotated veto: acted");
        assert_eq!(
            lp.common.lv
                .world
                .block(birch_pos[0], birch_pos[1], birch_pos[2]),
            state("minecraft:birch_log"),
            "birch_log rotated veto: block unchanged"
        );
        assert_eq!(
            mod_platform::__private::part_tests::take_tool_simulations(),
            vec![false],
            "birch_log rotated veto: part heard real action"
        );
        assert_eq!(
            lp.common.lv.world.random.get().state(),
            expected.state(),
            "level random must advance by exactly the rotation draw when the part vetoes the action"
        );
    });
    });
}

#[test]
#[ignore = "daily"]
fn a_block_part_can_deny_a_shovel_putting_out_a_campfire() {
    // The fixture's parts: a campfire is left alone by every tool.
    mod_platform::__private::part_tests::tool_modified_state_game_thread();
    native_guest_turn_tests::with_guests(|game| {
        game.with_turn(|game, lp| {
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let registry = game.pack.assets.registry;
            let state = |name: &str| registry.default_state(name).unwrap();
            let shovel = ItemStack::new("minecraft:iron_shovel", 1);
            let is_lit = |game: &sunrise_gameplay::game::ServerGame<'_>,
                          lp: &sunrise_gameplay::game::server_side::ServerTurn,
                          pos: [i32; 3],
                          block: &str| {
                let id = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
                let state = game.pack.assets.registry.state(id).unwrap();
                assert_eq!(&*state.name, block);
                state.properties.get("lit").map(String::as_str) == Some("true")
            };
            // Denied: the part's campfire stays lit. No part: the soul campfire goes out.
            for (block, doused) in [
                ("minecraft:campfire", false),
                ("minecraft:soul_campfire", true),
            ] {
                let pos = [if doused { 2 } else { 0 }, 64, 0];
                lp.common
                    .lv
                    .world
                    .set(pos[0], pos[1], pos[2], state(block))
                    .unwrap();
                assert!(is_lit(game, lp, pos, block), "{block} starts lit");
                assert_eq!(
                    game.use_campfire_douse(lp, &hit_on(pos), Some(&shovel))
                        .unwrap(),
                    doused,
                    "{block}"
                );
                assert_eq!(is_lit(game, lp, pos, block), !doused, "{block}: lit after");
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn block_transform_applies_consume_on_use_for_stackable_tool_and_update_from_neighbors() {
    use serde_json::json;
    use sunrise_sim::block_transform::Transformers;

    native_guest_turn_tests::with_guests(|game| {
        game.with_turn(|game, lp| {
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let registry = game.pack.assets.registry;
            let state = |name: &str| registry.default_state(name).unwrap();

            let mut items = game.common.res.items().clone();
            let item_map = Arc::make_mut(&mut items.items);
            for item_id in ["minecraft:stick", "minecraft:iron_axe", "minecraft:saddle"] {
                item_map
                    .get_mut(item_id)
                    .unwrap_or_else(|| panic!("{item_id} must exist"))
                    .block_transformer = Some("test:wand".into());
            }
            game.common.server_items = Some(Arc::new(items));

            let wand_rules = json!([
                {
                    "block_state_provider": {
                        "type": "minecraft:rule_based",
                        "rules": [{
                            "if_true": {
                                "type": "minecraft:matching_blocks",
                                "blocks": "minecraft:stone"
                            },
                            "then": { "id": "minecraft:oak_fence" }
                        }]
                    },
                    "sound": "minecraft:item.axe.strip",
                    "update_from_neighbors": true,
                    "consume_on_use": true,
                    "item_damage_per_use": 0
                },
                {
                    "block_state_provider": {
                        "type": "minecraft:rule_based",
                        "rules": [{
                            "if_true": {
                                "type": "minecraft:matching_blocks",
                                "blocks": "minecraft:dirt"
                            },
                            "then": { "id": "minecraft:oak_fence" }
                        }]
                    },
                    "sound": "minecraft:item.axe.strip",
                    "update_from_neighbors": false,
                    "consume_on_use": false,
                    "item_damage_per_use": 2
                }
            ]);
            let transformers = Transformers::build([("test:wand", &wand_rules)], registry).unwrap();
            game.common.res.set_transformers(Arc::new(transformers));

            // Give guest 4 stackable sticks in slot 0.
            let stack = ItemStack::new("minecraft:stick", 4);
            let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
            game.server.players.get_mut(key).unwrap().common.inventory[0] = Some(stack.clone());

            // Place target blocks with a solid stone neighbor to the east (+X).
            lp.common
                .lv
                .world
                .set(4, 64, 0, state("minecraft:stone"))
                .unwrap();
            lp.common
                .lv
                .world
                .set(5, 64, 0, state("minecraft:stone"))
                .unwrap();
            lp.common
                .lv
                .world
                .set(0, 64, 0, state("minecraft:dirt"))
                .unwrap();
            lp.common
                .lv
                .world
                .set(1, 64, 0, state("minecraft:stone"))
                .unwrap();

            // 1. update_from_neighbors=true, consume_on_use=true: fence connects east, stack shrinks 4 -> 3.
            game.as_player(lp, 12, |game, lp| {
                let held = lp.common.pl.inventory[0].clone().unwrap();
                assert!(
                    game.use_block_transformer(lp, &held, &hit_on([4, 64, 0]))
                        .unwrap()
                );
                assert_eq!(lp.common.pl.inventory[0].as_ref().map(|s| s.count), Some(3));
            })
            .unwrap();
            let connected = registry.state(lp.common.lv.world.block(4, 64, 0)).unwrap();
            assert_eq!(connected.name, "minecraft:oak_fence");
            assert_eq!(
                connected.properties.get("east").map(String::as_str),
                Some("true")
            );

            // 2. update_from_neighbors=false, consume_on_use=false: fence stays disconnected, stack stays 3.
            game.as_player(lp, 12, |game, lp| {
                let held = lp.common.pl.inventory[0].clone().unwrap();
                assert!(
                    game.use_block_transformer(lp, &held, &hit_on([0, 64, 0]))
                        .unwrap()
                );
                assert_eq!(lp.common.pl.inventory[0].as_ref().map(|s| s.count), Some(3));
            })
            .unwrap();
            let disconnected = registry.state(lp.common.lv.world.block(0, 64, 0)).unwrap();
            assert_eq!(disconnected.name, "minecraft:oak_fence");
            assert_eq!(
                disconnected.properties.get("east").map(String::as_str),
                Some("false")
            );

            // 3. Non-stackable damageable tool (iron_axe) with consume_on_use=false still takes
            //    configured item_damage_per_use=2.
            lp.common
                .lv
                .world
                .set(0, 64, 0, state("minecraft:dirt"))
                .unwrap();
            game.server.players.get_mut(key).unwrap().common.inventory[0] =
                Some(ItemStack::new("minecraft:iron_axe", 1));
            game.as_player(lp, 12, |game, lp| {
                let held = lp.common.pl.inventory[0].clone().unwrap();
                assert!(
                    game.use_block_transformer(lp, &held, &hit_on([0, 64, 0]))
                        .unwrap()
                );
                let after = lp.common.pl.inventory[0].as_ref().unwrap();
                assert_eq!(after.count, 1);
                assert_eq!(after.damage, 2);
            })
            .unwrap();

            // 4. Non-stackable non-damageable item (saddle) with consume_on_use=true is NOT consumed.
            lp.common
                .lv
                .world
                .set(4, 64, 0, state("minecraft:stone"))
                .unwrap();
            game.server.players.get_mut(key).unwrap().common.inventory[0] =
                Some(ItemStack::new("minecraft:saddle", 1));
            game.as_player(lp, 12, |game, lp| {
                let held = lp.common.pl.inventory[0].clone().unwrap();
                assert!(
                    game.use_block_transformer(lp, &held, &hit_on([4, 64, 0]))
                        .unwrap()
                );
                let after = lp.common.pl.inventory[0].as_ref().unwrap();
                assert_eq!(after.count, 1);
                assert_eq!(after.damage, 0);
            })
            .unwrap();

            // 5. Off-hand break: an iron axe in the off hand with 1 durability left breaks on
            //    transform, clearing offhand and leaving main-hand slot 0 untouched.
            lp.common
                .lv
                .world
                .set(0, 64, 0, state("minecraft:dirt"))
                .unwrap();
            let max_damage = game
                .common
                .server_items
                .as_deref()
                .unwrap()
                .stack_max_damage(&ItemStack::new("minecraft:iron_axe", 1));
            let mut worn_axe = ItemStack::new("minecraft:iron_axe", 1);
            worn_axe.damage = max_damage.saturating_sub(1);
            {
                let record = game.server.players.get_mut(key).unwrap();
                record.common.inventory[0] = Some(ItemStack::new("minecraft:stick", 2));
                record.common.offhand = Some(worn_axe.clone());
            }
            game.as_player(lp, 12, |game, lp| {
                let prev_hand = game.common.hand;
                game.common.hand = Hand::Off;
                let held = lp.common.pl.offhand.clone().unwrap();
                assert!(
                    game.use_block_transformer(lp, &held, &hit_on([0, 64, 0]))
                        .unwrap()
                );
                game.common.hand = prev_hand;
                assert!(lp.common.pl.offhand.is_none(), "off-hand axe must break");
                assert_eq!(
                    lp.common.pl.inventory[0].as_ref().map(|s| s.count),
                    Some(2),
                    "main-hand stack must remain untouched"
                );
            })
            .unwrap();
        });
    });
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;
