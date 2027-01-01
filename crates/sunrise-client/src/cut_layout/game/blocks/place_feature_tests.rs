//! `PlaceCommand.placeFeature` with an inline feature value
//! (`ResourceOrHolderArgument`): the same `Feature.place` as a named one,
//! reported by `commands.place.feature.success.inline`. The expected results
//! and messages are vanilla 26.3's (tools/test_place_feature_inline_parity.py).
use crate::game::load_resources;
use std::sync::Arc;
use sunrise_client::settings::Settings;
use sunrise_gameplay_common::game::Resources;
#[cfg(test)]
use sunrise_gameplay_common::game::execution_role;
use sunrise_gameplay_common::game::launch_options::Options;
use sunrise_gameplay_common::game::resource_load::Progress;
use sunrise_level::chunk::Chunk;

fn game(
    resources: &mut Option<std::sync::Arc<Resources>>,
) -> sunrise_gameplay::game::ServerGame<'_> {
    let root = crate::prepared_test_root::prepared_root(&[]);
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
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let res = resources.insert(loaded.resources);
    let mut game = sunrise_gameplay::game::ServerGame::new(
        res,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    game.with_turn(|game, lp| {
        game.build_registries();
        game.set_allow_commands(true);
        sunrise_gameplay_common::game::growth_features::install_live_features(
            &game.res,
            &game.pack,
            &game.options,
            &Default::default(),
        );
        assert!(
            game.res.behaviours().live_features().is_some(),
            "live features"
        );
        // `PlaceCommand.checkLoaded`: the 3x3 chunks around the position.
        for cx in -1..=1 {
            for cz in -1..=1 {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((cx, cz), Arc::new(Chunk::empty(cx, cz)));
                lp.common
                    .lv
                    .block_ticks
                    .add_empty_chunk(sunrise_core::position::ChunkPos::new(cx, cz))
                    .unwrap();
            }
        }
        assert!(game.run_command(lp, "fill 0 99 0 15 99 15 stone"));
        game.server.chat_capture = Some(Vec::new());
    });
    game
}

/// Runs `command` and returns whether it succeeded and the text of the one
/// message it sent, as vanilla 26.3 shows it.
fn run(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    command: &str,
) -> (bool, Option<String>) {
    game.server.chat_capture = Some(Vec::new());
    let ok = game.run_command(lp, command);
    let messages = game.server.chat_capture.take().unwrap_or_default();
    let text = messages.first().map(sunrise_game_data::text::Text::plain);
    (ok, text)
}

fn block_is(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    at: &str,
    block: &str,
) -> bool {
    run(game, lp, &format!("execute if block {at} {block}")).0
}

#[test]
#[ignore = "daily"]
fn an_inline_simple_block_feature_places_like_a_named_one() {
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    game.with_turn(|game, lp| {for (feature, at, placed) in [
        (
            r#"{type:"minecraft:simple_block",to_place:{id:"minecraft:stone"}}"#,
            "1 100 1",
            "minecraft:stone",
        ),
        (
            r#"{type:"minecraft:simple_block",to_place:{id:"minecraft:oak_log",properties:{axis:"x"}}}"#,
            "9 100 1",
            "minecraft:oak_log[axis=x]",
        ),
        (
            r#"{type:"minecraft:simple_block",to_place:{type:"minecraft:weighted",entries:[{data:"minecraft:diamond_block",weight:1}]}}"#,
            "13 100 1",
            "minecraft:diamond_block",
        ),
    ] {
        assert!(
            block_is(game, lp, at,"minecraft:air"),
            "{at} starts empty"
        );
        assert_eq!(
            run(game, lp, &format!("place feature {feature} {at}")),
            (
                true,
                Some(format!("Placed feature at {}", at.replace(' ', ", ")))
            ),
            "{feature}"
        );
        assert!(
            block_is(game, lp, at,placed),
            "{feature}: {placed} at {at}"
        );
    }
    // Air is a block the feature can place too.
    assert!(game.run_command(lp, "setblock 5 100 1 glass"));
    let air = r#"{type:"minecraft:simple_block",to_place:{id:"minecraft:air"}}"#;
    assert_eq!(
        run(game, lp, &format!("place feature {air} 5 100 1")),
        (true, Some("Placed feature at 5, 100, 1".to_owned()))
    );
    assert!(block_is(game, lp, "5 100 1", "minecraft:air"));});
}

/// A feature that does not place fails the command the same way, inline or
/// named; a named feature that places keeps its named message.
#[test]
#[ignore = "daily"]
fn inline_and_named_features_fail_and_succeed_alike() {
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    let failed = Some("Failed to place feature".to_owned());
    let dandelion = r#"{type:"minecraft:simple_block",to_place:{id:"minecraft:dandelion"}}"#;
    game.with_turn(|game, lp| {
        assert_eq!(
            run(game, lp, &format!("place feature {dandelion} 1 100 6")),
            (false, failed.clone())
        );
        assert!(
            block_is(game, lp, "1 100 6", "minecraft:air"),
            "a dandelion cannot stand on stone"
        );
        assert_eq!(
            run(game, lp, "place feature minecraft:sunflower 9 100 6"),
            (false, failed)
        );
        assert_eq!(
            run(game, lp, "place feature minecraft:patch_fire 5 100 6"),
            (
                true,
                Some("Placed \"minecraft:patch_fire\" at 5, 100, 6".to_owned())
            )
        );
        assert!(block_is(game, lp, "5 100 6", "minecraft:fire"));
    });
}

/// `placeFeature` passes the level random to `Feature.place` for an inline
/// value as for a named one: the vanilla `minecraft:flower_default` (a
/// weighted poppy or dandelion) and the same JSON inline pick the same flower
/// and leave the level random at the same point, seed by seed.
#[test]
#[ignore = "daily"]
fn an_inline_feature_draws_the_level_random_as_its_named_twin() {
    use sunrise_core::random::RandomSource;
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    let root = crate::prepared_test_root::prepared_root(&[]);
    let json =
        std::fs::read_to_string(root.join("data/minecraft/worldgen/feature/flower_default.json"))
            .expect("the vanilla feature");
    let inline: String = json.split_whitespace().collect::<Vec<_>>().join(" ");
    game.with_turn(|game, lp| {
        let flower = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                      lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                      at: &str| {
            ["minecraft:poppy", "minecraft:dandelion"]
                .into_iter()
                .find(|f| block_is(game, lp, at, f))
        };
        let mut seen = Vec::new();
        for (i, seed) in [1i64, 2, 3, 99, -7, 12345].into_iter().enumerate() {
            let x = i as i32 * 2;
            for z in [10, 12] {
                assert!(game.run_command(lp, &format!("setblock {x} 99 {z} grass_block")));
            }
            lp.common.lv.world.random.get_mut().set_seed(seed);
            let named_at = format!("{x} 100 10");
            assert!(
                run(
                    game,
                    lp,
                    &format!("place feature minecraft:flower_default {named_at}")
                )
                .0
            );
            let named = flower(game, lp, &named_at);
            let named_next = lp.common.lv.world.random.get().clone().next_long();
            lp.common.lv.world.random.get_mut().set_seed(seed);
            let inline_at = format!("{x} 100 12");
            assert!(run(game, lp, &format!("place feature {inline} {inline_at}")).0);
            assert_eq!(flower(game, lp, &inline_at), named, "seed {seed}");
            assert_eq!(
                lp.common.lv.world.random.get().clone().next_long(),
                named_next,
                "seed {seed}"
            );
            seen.push(named);
        }
        assert!(
            seen.iter().all(Option::is_some),
            "a flower each time: {seen:?}"
        );
    });
}

/// Live `/place feature` with a foreign `id: "minecraft:chest"` on `suspicious_sand` loads onto `Brushable`.
#[test]
#[ignore = "daily"]
fn a_template_feature_replacing_a_chest_with_suspicious_sand_loads_the_brushable_entity() {
    use sunrise_core::nbt::Tag;
    use sunrise_level::containers::BlockEntity;

    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    game.with_turn(|game, lp| {
        let feature = r#"{type:"minecraft:template",templates:[{weight:1,data:{id:"minecraft:igloo/bottom",rotations:["none"]}}],processors:{processors:[{processor_type:"minecraft:rule",rules:[{input_predicate:{predicate_type:"minecraft:block_match",block:"minecraft:chest"},location_predicate:{predicate_type:"minecraft:always_true"},output_state:{id:"minecraft:suspicious_sand"},block_entity_modifier:{type:"minecraft:append_static",data:{id:"minecraft:chest",LootTable:"minecraft:archaeology/desert_well"}}}]}]}}"#;
        let (ok, message) = run(game, lp, &format!("place feature {feature} 8 100 8"));
        assert!(ok, "place feature failed: {message:?}");

        let suspicious = game
            .pack
            .assets
            .registry
            .default_state("minecraft:suspicious_sand")
            .expect("suspicious_sand state");
        let mut found = Vec::new();
        for x in 0..=16 {
            for y in 95..=115 {
                for z in 0..=16 {
                    if lp.common.lv.world.block(x, y, z) == suspicious {
                        found.push((x, y, z));
                    }
                }
            }
        }
        assert!(
            !found.is_empty(),
            "expected the replaced chest to place suspicious_sand in the template volume"
        );
        for pos in found {
            let entity = lp
                .common
                .lv
                .world
                .block_entities
                .get(&pos)
                .unwrap_or_else(|| panic!("expected a brushable block entity at {pos:?}"));
            let BlockEntity::Brushable(brushable) = entity else {
                panic!("expected Brushable block entity at {pos:?}, got {entity:?}");
            };
            assert_eq!(
                brushable.loot_table,
                Some(Tag::String("minecraft:archaeology/desert_well".into())),
                "expected processor-preserved loot table on brushable block at {pos:?}"
            );
        }
    });
}

/// NBT-free template suspicious sand over a sculk sensor or creaking heart survives deferred cleanup.
#[test]
#[ignore = "daily"]
fn a_template_feature_placing_nbt_free_suspicious_sand_over_a_sculk_sensor_keeps_the_brushable_entity()
 {
    use sunrise_level::containers::BlockEntity;

    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    game.with_turn(|game, lp| {
        game.sculk_prepare(lp);
        assert!(game.run_command(lp, "setblock 6 100 6 minecraft:sculk_sensor"));
        assert!(matches!(
            lp.common.lv.world.block_entities.get(&(6, 100, 6)),
            Some(BlockEntity::Sculk(_))
        ));

        let nbt_free = r#"{type:"minecraft:template",templates:[{weight:1,data:{id:"minecraft:empty",rotations:["none"]}}],processors:{processors:[{processor_type:"minecraft:rule",rules:[{input_predicate:{predicate_type:"minecraft:block_match",block:"minecraft:air"},location_predicate:{predicate_type:"minecraft:always_true"},output_state:{id:"minecraft:suspicious_sand"},block_entity_modifier:{type:"minecraft:passthrough"}}]}]}}"#;
        let (ok, message) = run(game, lp, &format!("place feature {nbt_free} 6 100 6"));
        assert!(ok, "place feature failed: {message:?}");
        assert!(block_is(game, lp, "6 100 6", "minecraft:suspicious_sand"));
        assert!(
            !lp.common.lv.world.watched_writes.is_empty(),
            "expected deferred sculk cleanup to be queued"
        );
        assert!(
            matches!(
                lp.common.lv.world.block_entities.get(&(6, 100, 6)),
                Some(BlockEntity::Brushable(_))
            ),
            "expected default Brushable entity immediately after replacing sculk sensor"
        );

        // Replacing a sculk sensor with an NBT-bearing sculk shrieker must survive sculk_sync_writes too.
        assert!(game.run_command(lp, "setblock 7 100 6 minecraft:sculk_sensor"));
        let shrieker_nbt = r#"{type:"minecraft:template",templates:[{weight:1,data:{id:"minecraft:empty",rotations:["none"]}}],processors:{processors:[{processor_type:"minecraft:rule",rules:[{input_predicate:{predicate_type:"minecraft:block_match",block:"minecraft:air"},location_predicate:{predicate_type:"minecraft:always_true"},output_state:{id:"minecraft:sculk_shrieker"},block_entity_modifier:{type:"minecraft:append_static",data:{warning_level:3}}}]}]}}"#;
        let (ok, message) = run(game, lp, &format!("place feature {shrieker_nbt} 7 100 6"));
        assert!(ok, "shrieker place feature failed: {message:?}");

        // Deferred sculk cleanup must retire the old sensor without deleting the replacement entities.
        game.sculk_sync_index(lp);
        game.tick_sculk_entities(lp);
        assert!(lp.common.lv.world.watched_writes.is_empty());
        assert!(
            matches!(
                lp.common.lv.world.block_entities.get(&(6, 100, 6)),
                Some(BlockEntity::Brushable(_))
            ),
            "expected Brushable entity to survive deferred sculk cleanup"
        );
        let (ok, data) = run(game, lp, "data get block 6 100 6 id");
        assert!(ok, "data get block failed: {data:?}");
        assert!(
            data.as_deref()
                .is_some_and(|line| line.contains("minecraft:brushable_block")),
            "unexpected brushable id output: {data:?}"
        );
        let Some(BlockEntity::Sculk(shrieker)) =
            lp.common.lv.world.block_entities.get(&(7, 100, 6))
        else {
            panic!("expected sculk shrieker at (7, 100, 6)");
        };
        assert_eq!(shrieker.warning_level, 3);
        assert_eq!(shrieker.id(), "minecraft:sculk_shrieker");

        // Replacing a creaking heart with NBT-free suspicious sand must also survive its deferred tick.
        assert!(game.run_command(lp, "setblock 8 100 6 minecraft:creaking_heart"));
        assert!(matches!(
            lp.common.lv.world.block_entities.get(&(8, 100, 6)),
            Some(BlockEntity::CreakingHeart(_))
        ));
        let (ok, message) = run(game, lp, &format!("place feature {nbt_free} 8 100 6"));
        assert!(ok, "place feature over creaking heart failed: {message:?}");
        game.tick_creaking_heart(lp, (8, 100, 6)).unwrap();
        assert!(
            matches!(
                lp.common.lv.world.block_entities.get(&(8, 100, 6)),
                Some(BlockEntity::Brushable(_))
            ),
            "expected Brushable entity to survive creaking heart tick"
        );
    });
}

/// Replacing a creaking heart with a template feature tears down its protector and keeps the replacement block entity.
#[test]
#[ignore = "daily"]
fn a_template_feature_replacing_a_creaking_heart_removes_its_protector_and_keeps_the_replacement() {
    use mod_api::EntityId;
    use sunrise_gameplay_common::game::creatures::SpawnSite;
    use sunrise_level::containers::BlockEntity;

    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    game.with_turn(|game, lp| {
        assert!(game.run_command(
            lp,
            "setblock 8 100 6 minecraft:creaking_heart[axis=y,creaking_heart_state=awake]"
        ));
        let id = game
            .spawn_mob(
                lp,
                "minecraft:creaking",
                [8.5, 101.0, 6.5],
                true,
                SpawnSite::Finalizing(sunrise_sim::mobs::spawn_rules::Reason::Command),
            )
            .expect("creaking spawns");
        let mob_key = lp
            .common
            .lv
            .store
            .by_id(EntityId::new(id).unwrap())
            .and_then(|occupant| occupant.entity_key())
            .expect("creaking key");
        let uuid = lp.common.lv.store.base(mob_key).unwrap().uuid;
        let Some(BlockEntity::CreakingHeart(heart)) =
            lp.common.lv.world.block_entities.get_mut(&(8, 100, 6))
        else {
            panic!("expected CreakingHeart at (8, 100, 6)");
        };
        heart.creaking = Some((Some(id), uuid));
        heart.ticker = 20;
        assert!(lp.common.lv.store.is_live(mob_key));

        let nbt_free = r#"{type:"minecraft:template",templates:[{weight:1,data:{id:"minecraft:empty",rotations:["none"]}}],processors:{processors:[{processor_type:"minecraft:rule",rules:[{input_predicate:{predicate_type:"minecraft:block_match",block:"minecraft:air"},location_predicate:{predicate_type:"minecraft:always_true"},output_state:{id:"minecraft:suspicious_sand"},block_entity_modifier:{type:"minecraft:passthrough"}}]}]}}"#;
        let (ok, message) = run(game, lp, &format!("place feature {nbt_free} 8 100 6"));
        assert!(ok, "place feature over creaking heart failed: {message:?}");
        assert!(block_is(game, lp, "8 100 6", "minecraft:suspicious_sand"));
        assert!(
            !lp.common.lv.store.is_live(mob_key) && !lp.common.lv.bodies.mobs.contains(mob_key),
            "template replacement of creaking heart must tear down its protector"
        );
        assert!(
            matches!(
                lp.common.lv.world.block_entities.get(&(8, 100, 6)),
                Some(BlockEntity::Brushable(_))
            ),
            "expected Brushable entity to remain intact after creaking heart removal"
        );
        game.tick_creaking_heart(lp, (8, 100, 6)).unwrap();
        assert!(
            matches!(
                lp.common.lv.world.block_entities.get(&(8, 100, 6)),
                Some(BlockEntity::Brushable(_))
            ),
            "expected Brushable entity to survive any stray creaking heart tick"
        );
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
