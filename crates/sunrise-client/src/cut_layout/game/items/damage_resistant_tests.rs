//! The effective damage-resistant component at its actual item-damage callers.
use std::sync::Arc;
use sunrise_core::{geometry::Vec3, position::BlockPos};
use sunrise_gameplay::game::server_side::{ServerAt, ServerTurn};
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_level::world::World;
use sunrise_sim::entities::ItemEntity;
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::store::key::EntityKey;
use {
    sunrise_gameplay::game::native_entity_refs::tests::with_game,
    sunrise_gameplay::game::native_entity_refs::tests::with_game_at,
};

fn stack(input: &str) -> ItemStack {
    let (item, patch) = input
        .split_once('[')
        .map_or((input, None), |(item, patch)| {
            (item, Some(patch.strip_suffix(']').unwrap()))
        });
    let item = sunrise_core::identifier::Identifier::parse(item).unwrap();
    let mut stack = ItemStack::new(&item.to_string(), 1);
    if let Some(patch) = patch {
        if patch == "!damage_resistant" {
            stack.data_mut().set_other(
                "!minecraft:damage_resistant",
                Some(sunrise_core::nbt::Tag::Compound(Default::default())),
            );
        } else {
            let value = patch.strip_prefix("damage_resistant=").unwrap();
            let (value, _) = sunrise_core::nbt::parse_snbt(value).unwrap();
            stack
                .data_mut()
                .set_other("minecraft:damage_resistant", Some(value));
        }
    }
    stack
}

fn prepare(game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut ServerTurn) {
    game.options.dedicated = Some(Vec::new());
    game.replace_world_for_test(lp, World::new(game.res.facts().air, 1));
    lp.common
        .lv
        .world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    lp.common
        .pl
        .player
        .set_live(PlayerMotion::new(game.motion, Vec3::new(8.5, 70.0, 8.5)));
    game.update_chunk_tickets(lp);
    assert!(game.entity_ticking_area(lp)(4, 4));
}

fn drop_stack(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut ServerTurn,
    input: &str,
    position: [f64; 3],
) -> u32 {
    game.spawn_item(lp, stack(input), position, [0.0; 3], 100);
    let id = game.server.next_entity;
    let key = key_of(lp, id).unwrap();
    lp.common.lv.bodies.items.get_mut(key).unwrap().no_gravity = true;
    game.server.ticked_entities_through = game.server.next_entity;
    id
}

fn key_of(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

fn live_item(lp: &ServerTurn, id: u32) -> Option<&ItemEntity> {
    let key = key_of(lp, id)?;
    lp.common
        .lv
        .store
        .base(key)
        .filter(|base| !base.is_removed())?;
    lp.common.lv.bodies.items.get(key)
}

fn item(lp: &ServerTurn, id: u32) -> &ItemEntity {
    live_item(lp, id).unwrap()
}

fn discard_items(game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut ServerTurn) {
    let ids: Vec<u32> = lp
        .common
        .lv
        .bodies
        .items
        .iter()
        .filter_map(|(key, _)| lp.common.lv.store.base(key))
        .filter(|base| !base.is_removed())
        .map(|base| base.id.get())
        .collect();
    for id in ids {
        let entity = game.entity(lp, id).unwrap();
        assert!(game.entity_discard(lp, entity));
    }
}

fn place(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut ServerTurn,
    id: u32,
    position: [f64; 3],
) {
    game.entity(lp, id)
        .unwrap()
        .set_pos(&mut ServerAt { g: game, lp }, position)
        .unwrap();
    stop(game, lp, id);
}

fn stop(game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut ServerTurn, id: u32) {
    game.entity(lp, id)
        .unwrap()
        .set_delta_movement(&mut ServerAt { g: game, lp }, [0.0; 3])
        .unwrap();
}

fn lava(game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut ServerTurn) {
    let lava = game
        .pack
        .assets
        .registry
        .default_state("minecraft:lava")
        .unwrap();
    for y in 64..=68 {
        lp.common.lv.world.set(4, y, 4, lava).unwrap();
    }
}

#[test]
#[ignore = "daily"]
fn effective_resistance_matches_the_six_stack_five_damage_table() {
    with_game(|game| {
        let damage = [
            "minecraft:in_fire",
            "minecraft:lava",
            "minecraft:cactus",
            "minecraft:explosion",
            "minecraft:lightning_bolt",
        ];
        let cases = [
            ("netherite_sword", [false, false, true, true, true]),
            (
                "netherite_sword[!damage_resistant]",
                [true, true, true, true, true],
            ),
            (
                r##"stone[damage_resistant={types:"#minecraft:panic_environmental_causes"}]"##,
                [false, false, false, true, false],
            ),
            ("nether_star", [true, true, true, false, true]),
            (
                "nether_star[!damage_resistant]",
                [true, true, true, true, true],
            ),
            (
                r##"diamond[damage_resistant={types:"#minecraft:is_explosion"}]"##,
                [true, true, true, false, true],
            ),
        ];
        for (input, expected) in cases {
            let stack = stack(input);
            for (damage, expected) in damage.into_iter().zip(expected) {
                assert_eq!(
                    game.stack_can_be_hurt_by(&stack, damage),
                    Some(expected),
                    "{input} against {damage}"
                );
            }
        }
        // Identifier::parse also gives an empty namespace the minecraft default.
        for types in [":lava", "#:is_fire"] {
            let input = format!("stone[damage_resistant={{types:\"{types}\"}}]");
            assert_eq!(
                game.stack_can_be_hurt_by(&stack(&input), "minecraft:lava"),
                Some(false)
            );
        }
    });
}

#[test]
#[ignore = "daily"]
fn removed_netherite_resistance_dies_on_the_second_lava_hurt() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            prepare(game, lp);
            lava(game, lp);
            let id = drop_stack(
                game,
                lp,
                "netherite_sword[!damage_resistant]",
                [4.5, 64.0, 4.5],
            );
            assert_eq!(item(lp, id).health, 5);
            game.tick_entities_walk(lp, true).unwrap();
            assert_eq!(item(lp, id).health, 1);
            assert_eq!(item(lp, id).age, 1);
            game.tick_entities_walk(lp, true).unwrap();
            assert!(live_item(lp, id).is_none());
        });
    });
}

#[test]
#[ignore = "daily"]
fn environmental_tag_stone_keeps_five_health_for_forty_lava_ticks() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            prepare(game, lp);
            lava(game, lp);
            let id = drop_stack(
                game,
                lp,
                r##"stone[damage_resistant={types:"#minecraft:panic_environmental_causes"}]"##,
                [4.5, 64.0, 4.5],
            );
            for _ in 0..40 {
                game.tick_entities_walk(lp, true).unwrap();
                assert_eq!(item(lp, id).health, 5);
            }
            assert_eq!(item(lp, id).age, 40);
        });
    });
}

#[test]
#[ignore = "daily"]
fn tnt_destroys_an_unprotected_star_and_spares_an_explosion_resistant_diamond() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            prepare(game, lp);
            let star = drop_stack(game, lp, "nether_star[!damage_resistant]", [4.5, 64.0, 4.5]);
            let diamond = drop_stack(
                game,
                lp,
                r##"diamond[damage_resistant={types:"#minecraft:is_explosion"}]"##,
                [4.5, 64.0, 4.5],
            );
            game.spawn_primed_tnt(lp, BlockPos::new(4, 64, 4), false, None, None);
            let (tnt, tnt_id) = lp
                .common
                .lv
                .bodies
                .tnts
                .iter()
                .next()
                .map(|(key, _)| (key, lp.common.lv.store.base(key).unwrap().id.get()))
                .unwrap();
            let body = lp.common.lv.bodies.tnts.get_mut(tnt).unwrap();
            body.fuse = 1;
            body.no_gravity = true;
            stop(game, lp, tnt_id);
            game.tick_tnt_body(lp, tnt).unwrap();
            assert!(
                lp.common.lv.bodies.tnts.iter().len() == 0,
                "the primed TNT actually detonated"
            );
            assert!(live_item(lp, star).is_none());
            assert_eq!(item(lp, diamond).health, 5);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_mod_items_default_cactus_resistance_keeps_five_health_for_ten_ticks() {
    // Give the owning resource load a private mod-item report and registry, as
    // native_components' changed-default fixture does. Shared resources are read-only.
    let root = tempfile::tempdir().unwrap();
    let source = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    for entry in std::fs::read_dir(&source).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name() != "items.json" && entry.file_name() != "command-registries.json" {
            #[cfg(unix)]
            std::os::unix::fs::symlink(entry.path(), root.path().join(entry.file_name())).unwrap();
            #[cfg(not(unix))]
            panic!("this resource-overlay fixture requires Unix symlinks");
        }
    }
    let mut defaults: serde_json::Value =
        serde_json::from_slice(&std::fs::read(source.join("items.json")).unwrap()).unwrap();
    defaults["fixture:cactus_item"] = defaults["minecraft:stone"].clone();
    defaults["fixture:cactus_item"]["minecraft:damage_resistant"] =
        serde_json::json!({"types": "minecraft:cactus"});
    std::fs::write(
        root.path().join("items.json"),
        serde_json::to_vec(&defaults).unwrap(),
    )
    .unwrap();
    let mut registries: serde_json::Value =
        serde_json::from_slice(&std::fs::read(source.join("command-registries.json")).unwrap())
            .unwrap();
    registries["items"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!("fixture:cactus_item"));
    std::fs::write(
        root.path().join("command-registries.json"),
        serde_json::to_vec(&registries).unwrap(),
    )
    .unwrap();
    with_game_at(root.path().to_path_buf(), |game| {
        game.with_turn(|game, lp| {
            prepare(game, lp);
            let cactus = game
                .pack
                .assets
                .registry
                .default_state("minecraft:cactus")
                .unwrap();
            lp.common.lv.world.set(4, 64, 4, cactus).unwrap();
            let stone = drop_stack(game, lp, "minecraft:stone", [5.08, 64.0, 4.5]);
            game.tick_entities_walk(lp, true).unwrap();
            assert_eq!(item(lp, stone).health, 4, "the tick really touches cactus");
            discard_items(game, lp);
            let id = drop_stack(game, lp, "fixture:cactus_item", [5.08, 64.0, 4.5]);
            assert!(
                item(lp, id).stack.data().is_none(),
                "resistance comes from defaults"
            );
            for _ in 0..10 {
                // Keep the item touching the cactus block while outside its inset collision box.
                place(game, lp, id, [5.08, 64.0, 4.5]);
                game.tick_entities_walk(lp, true).unwrap();
                assert_eq!(item(lp, id).health, 5);
            }
            assert_eq!(item(lp, id).age, 10);
        });
    });
}

#[test]
#[ignore = "daily"]
fn damage_command_uses_effective_item_resistance() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            prepare(game, lp);
            game.build_registries();
            for (input, damage, expected_health) in [
                ("netherite_sword", "lava", 5),
                ("netherite_sword[!damage_resistant]", "lava", 1),
                (
                    r##"stone[damage_resistant={types:"#minecraft:panic_environmental_causes"}]"##,
                    "lava",
                    5,
                ),
                ("nether_star", "explosion", 5),
                ("nether_star[!damage_resistant]", "explosion", 1),
                (
                    r##"diamond[damage_resistant={types:"#minecraft:is_explosion"}]"##,
                    "explosion",
                    5,
                ),
            ] {
                discard_items(game, lp);
                let id = drop_stack(game, lp, input, [4.5, 64.0, 4.5]);
                let command =
                    format!("damage @e[type=minecraft:item,limit=1] 4 minecraft:{damage}");
                let success = game.as_console(lp, |game, lp| game.run_command(lp, &command));
                assert_eq!(success, expected_health == 1, "{input}: {command}");
                assert_eq!(item(lp, id).health, expected_health, "{input}: {command}");
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn dropped_item_hurt_uses_default_and_stack_fire_resistance() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            prepare(game, lp);
            game.build_registries();
            for (input, damage, expected_health) in [
                ("netherite_sword", "in_fire", 5),
                ("netherite_sword", "hot_floor", 5),
                (
                    r##"stone[damage_resistant={types:"minecraft:in_fire"}]"##,
                    "in_fire",
                    5,
                ),
                (
                    r##"stone[damage_resistant={types:"minecraft:in_fire"}]"##,
                    "hot_floor",
                    1,
                ),
                (
                    r##"stone[damage_resistant={types:"#minecraft:is_fire"}]"##,
                    "in_fire",
                    5,
                ),
                (
                    r##"stone[damage_resistant={types:"#minecraft:is_fire"}]"##,
                    "hot_floor",
                    5,
                ),
                ("stone", "hot_floor", 1),
            ] {
                discard_items(game, lp);
                let id = drop_stack(game, lp, input, [4.5, 64.0, 4.5]);
                let command =
                    format!("damage @e[type=minecraft:item,limit=1] 4 minecraft:{damage}");
                let success = game.as_console(lp, |game, lp| game.run_command(lp, &command));
                assert_eq!(success, expected_health == 1, "{input}: {command}");
                assert_eq!(item(lp, id).health, expected_health, "{input}: {command}");
            }
        })
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_components::NativeComponentsGameExt1 as _;
