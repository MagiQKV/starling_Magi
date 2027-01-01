//! A block's parts decide whether a player breaking it destroyed it (`on_destroyed_by_player`),
//! in place of `playerWillDestroy` and the removal.
use std::{path::PathBuf, sync::Arc};
use sunrise_core::{geometry::Vec3, position::ChunkPos};
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_sim::motion::PlayerMotion;
use sunrise_world::registry::BlockStateId;
use {
    sunrise_gameplay::game::native_entity_refs::tests::with_game,
    sunrise_gameplay_common::game::BlockEntity,
};

const POS: [i32; 3] = [5, 63, 4];

/// A survival player standing in an empty chunk of a serving world (the parts' writes need a
/// server), with the destroy fixture's parts installed on this thread. Returns the scratch
/// world folder to remove.
fn breaking_player(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> PathBuf {
    game.options.dedicated = Some(Vec::new());
    let scratch = std::env::temp_dir().join(format!(
        "sunrise-destroyed-part-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&scratch).unwrap();
    game.server.session.install_fixture_root(scratch.clone());
    lp.common
        .pl
        .player
        .set_live(PlayerMotion::new(game.motion, Vec3::new(4.5, 62.0, 4.5)));
    lp.common.pl.player.as_mut().unwrap().ground.on_ground = true;
    lp.common.pl.creative = false;
    game.build_registries();
    game.set_allow_commands(true);
    assert!(game.run_command(lp, "gamemode survival"));
    lp.common
        .lv
        .world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    lp.common
        .lv
        .block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    scratch
}

fn place(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    block: &str,
) -> BlockStateId {
    let state = game.pack.assets.registry.default_state(block).unwrap();
    lp.common
        .lv
        .world
        .set(POS[0], POS[1], POS[2], state)
        .unwrap();
    state
}

fn at(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> BlockStateId {
    lp.common.lv.world.block(POS[0], POS[1], POS[2])
}

fn dropped(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    item: &str,
) -> u32 {
    lp.common
        .lv
        .bodies
        .items
        .iter()
        .filter(|(_, dropped)| &*dropped.stack.item == item)
        .map(|(_, dropped)| dropped.stack.count)
        .sum()
}

#[test]
#[ignore = "daily"]
fn a_block_part_decides_whether_a_player_breaking_a_block_destroyed_it() {
    // The fixture's parts: snow loses one layer per break and stays, down to the last, which
    // vanilla removes; glass is removed by its part, which answers that it was destroyed.
    mod_platform::__private::part_tests::destroyed_by_player_game_thread();
    with_game(|game| {
        game.with_turn(|game, lp| {
            let scratch = breaking_player(game, lp);
            let registry = game.pack.assets.registry;
            let snow = |layers: u32| {
                registry
                    .resolve(&sunrise_world::chunk::BlockState {
                        name: "minecraft:snow".into(),
                        properties: [("layers".to_string(), layers.to_string())].into(),
                    })
                    .unwrap()
            };
            let air = registry.default_state("minecraft:air").unwrap();

            // Three layers, broken by a bare hand: each break takes a layer, drops its snowball and
            // leaves the block; the last layer is vanilla's removal.
            lp.common
                .lv
                .world
                .set(POS[0], POS[1], POS[2], snow(3))
                .unwrap();
            lp.common.lv.bodies.items = Default::default();
            for (layers, snowballs) in [(2, 1), (1, 2)] {
                game.break_block(lp, POS).unwrap();
                assert_eq!(at(game, lp), snow(layers), "{layers} layers are left");
                assert_eq!(dropped(game, lp, "minecraft:snowball"), snowballs);
            }
            game.break_block(lp, POS).unwrap();
            assert_eq!(at(game, lp), air);
            // The bare hand never harvests snow, and the stack it holds is empty: the part's own
            // snowballs are the only ones.
            assert_eq!(dropped(game, lp, "minecraft:snowball"), 2);
            assert_eq!(
                mod_platform::__private::part_tests::take_destroys(),
                vec![(false, 0); 3]
            );

            // The part removes glass itself and answers that it did: a destroyed block.
            place(game, lp, "minecraft:glass");
            game.break_block(lp, POS).unwrap();
            assert_eq!(at(game, lp), air);
            // Glass needs no tool, so a bare hand harvests it.
            assert_eq!(
                mod_platform::__private::part_tests::take_destroys(),
                vec![(true, 0)]
            );

            // No part: vanilla's removal and drops.
            place(game, lp, "minecraft:dirt");
            lp.common.lv.bodies.items = Default::default();
            game.break_block(lp, POS).unwrap();
            assert_eq!(at(game, lp), air);
            assert_eq!(dropped(game, lp, "minecraft:dirt"), 1);
            assert_eq!(mod_platform::__private::part_tests::take_destroys(), vec![]);
            std::fs::remove_dir_all(scratch).unwrap();
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_part_keeping_the_block_replaces_player_will_destroy_in_creative() {
    // The fixture's parts keep a shulker box and a tripwire (`Some(false)`).
    mod_platform::__private::part_tests::destroyed_by_player_game_thread();
    with_game(|game| {
        game.with_turn(|game, lp| {
            let scratch = breaking_player(game, lp);
            assert!(game.run_command(lp, "gamemode creative"));
            lp.common.pl.creative = true;
            let air = game
                .pack
                .assets
                .registry
                .default_state("minecraft:air")
                .unwrap();
            let key = (POS[0], POS[1], POS[2]);
            // ShulkerBoxBlock.playerWillDestroy drops the filled box before the part can keep the block.
            for (block, kept) in [
                ("minecraft:shulker_box", true),
                ("minecraft:white_shulker_box", false),
            ] {
                let state = place(game, lp, block);
                let mut slots = vec![None; 27];
                slots[0] = Some(ItemStack::new("minecraft:stone", 3));
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert(key, BlockEntity::Chest(slots));
                lp.common.lv.bodies.items = Default::default();
                game.break_block(lp, POS).unwrap();
                assert_eq!(at(game, lp), if kept { state } else { air }, "{block}");
                assert_eq!(dropped(game, lp, block), 1, "{block}: dropped");
                lp.common.lv.world.block_entities.remove(&key);
            }
            // TripWireBlock.playerWillDestroy disarms the tripwire before the part keeps it.
            *game.held_mut(&mut lp.common) = Some(ItemStack::new("minecraft:shears", 1));
            let tripwire = place(game, lp, "minecraft:tripwire");
            let disarmed = game.with_props(tripwire, &[("disarmed", "true")]).unwrap();
            game.break_block(lp, POS).unwrap();
            assert_eq!(at(game, lp), disarmed);
            // Creative never harvests; the shears are the tool.
            assert_eq!(
                mod_platform::__private::part_tests::take_destroys(),
                vec![(false, 0), (false, 1)]
            );
            std::fs::remove_dir_all(scratch).unwrap();
        });
    });
}

#[test]
#[ignore = "daily"]
fn the_parts_answer_decides_the_tool_wear_and_the_statistics() {
    mod_platform::__private::part_tests::destroyed_by_player_game_thread();
    with_game(|game| {
        game.with_turn(|game, lp| {
            let scratch = breaking_player(game, lp);
            let registry = game.pack.assets.registry;
            let two_layers = registry
                .resolve(&sunrise_world::chunk::BlockState {
                    name: "minecraft:snow".into(),
                    properties: [("layers".to_string(), "2".to_string())].into(),
                })
                .unwrap();
            // The tool wears and counts as used even if the part keeps the block.
            for (block, tool, mined_block) in [
                ("minecraft:snow", "minecraft:iron_shovel", false),
                ("minecraft:glass", "minecraft:iron_pickaxe", true),
                ("minecraft:dirt", "minecraft:iron_shovel", true),
            ] {
                if block == "minecraft:snow" {
                    lp.common
                        .lv
                        .world
                        .set(POS[0], POS[1], POS[2], two_layers)
                        .unwrap();
                } else {
                    place(game, lp, block);
                }
                *game.held_mut(&mut lp.common) = Some(ItemStack::new(tool, 1));
                let used = lp.common.pl.stats.get("used", tool);
                let mined = lp.common.pl.stats.get("mined", block);
                game.break_block(lp, POS).unwrap();
                assert_eq!(game.held(&lp.common).unwrap().damage, 1, "{block}: wear");
                assert_eq!(
                    lp.common.pl.stats.get("used", tool) - used,
                    1,
                    "{block}: used"
                );
                assert_eq!(
                    lp.common.pl.stats.get("mined", block) - mined,
                    i32::from(mined_block),
                    "{block}: mined"
                );
            }
            // The shovel harvests snow, the pickaxe glass; dirt has no part to ask.
            assert_eq!(
                mod_platform::__private::part_tests::take_destroys(),
                vec![(true, 1), (true, 1)]
            );
            std::fs::remove_dir_all(scratch).unwrap();
        });
    });
}

#[test]
#[ignore = "daily"]
fn the_mods_harvest_answer_is_read_once_after_the_removal() {
    mod_platform::__private::part_tests::destroyed_by_player_game_thread();
    with_game(|game| {
        game.with_turn(|game, lp| {
            let scratch = breaking_player(game, lp);
            let air = game
                .pack
                .assets
                .registry
                .default_state("minecraft:air")
                .unwrap();
            // (tool, whether it harvests stone: vanilla's pickaxe requirement)
            for (tool, harvests) in [(None, false), (Some("minecraft:iron_pickaxe"), true)] {
                place(game, lp, "minecraft:stone");
                *game.held_mut(&mut lp.common) = tool.map(|tool| ItemStack::new(tool, 1));
                lp.common.lv.bodies.items = Default::default();
                game.break_block(lp, POS).unwrap();
                assert_eq!(at(game, lp), air, "{tool:?}: vanilla's removal");
                assert_eq!(
                    mod_platform::__private::part_tests::take_harvest_reads(),
                    vec![true],
                    "{tool:?}: one harvest read before the part handles removal"
                );
                assert_eq!(
                    mod_platform::__private::part_tests::take_destroys(),
                    vec![(harvests, u32::from(tool.is_some()))],
                    "{tool:?}"
                );
                assert_eq!(
                    dropped(game, lp, "minecraft:cobblestone"),
                    u32::from(harvests),
                    "{tool:?}: drops"
                );
            }
            std::fs::remove_dir_all(scratch).unwrap();
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_pots_harvest_listener_runs_once_and_sees_it_cracked() {
    // playerWillDestroy cracks a pot broken with a pickaxe before the removal, and the harvest is
    // asked of that adjusted state, once.
    mod_platform::__private::part_tests::destroyed_by_player_game_thread();
    with_game(|game| {
        game.with_turn(|game, lp| {
            let scratch = breaking_player(game, lp);
            place(game, lp, "minecraft:decorated_pot");
            *game.held_mut(&mut lp.common) = Some(ItemStack::new("minecraft:iron_pickaxe", 1));
            game.break_block(lp, POS).unwrap();
            assert_eq!(
                mod_platform::__private::part_tests::take_pot_harvest_reads(),
                vec![true],
                "one harvest read, of the cracked pot"
            );
            std::fs::remove_dir_all(scratch).unwrap();
        });
    });
}

#[test]
#[ignore = "daily"]
fn denied_ice_does_not_melt_above_solid_ground() {
    mod_platform::__private::part_tests::destroyed_by_player_game_thread();
    with_game(|game| {
        game.with_turn(|game, lp| {
            let scratch = breaking_player(game, lp);
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            lp.common
                .lv
                .world
                .set(POS[0], POS[1] - 1, POS[2], stone)
                .unwrap();
            let ice = place(game, lp, "minecraft:ice");
            game.break_block(lp, POS).unwrap();
            assert_eq!(at(game, lp), ice);
            assert_eq!(dropped(game, lp, "minecraft:ice"), 0);
            std::fs::remove_dir_all(scratch).unwrap();
        });
    });
}

/// Like `breaking_player`, using a held console body so `with_turn`'s rest check passes.
fn breaking_double_plant_player(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> PathBuf {
    game.options.dedicated = Some(Vec::new());
    let scratch = std::env::temp_dir().join(format!(
        "sunrise-destroyed-part-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&scratch).unwrap();
    game.server.session.install_fixture_root(scratch.clone());
    game.hold_console_body(
        lp,
        Box::new(PlayerMotion::new(game.motion, Vec3::new(4.5, 62.0, 4.5))),
    );
    lp.common.pl.player.as_mut().unwrap().ground.on_ground = true;
    lp.common.pl.creative = false;
    game.build_registries();
    game.set_allow_commands(true);
    assert!(game.run_command(lp, "gamemode survival"));
    lp.common
        .lv
        .world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    lp.common
        .lv
        .block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    scratch
}

/// Both halves of the double plant `block` standing at `POS` and the block above it.
fn place_double_plant(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    block: &str,
) {
    for (half, y) in [("lower", POS[1]), ("upper", POS[1] + 1)] {
        let state = game
            .pack
            .assets
            .registry
            .resolve(&sunrise_world::chunk::BlockState {
                name: block.into(),
                properties: [("half".to_string(), half.to_string())].into(),
            })
            .unwrap();
        lp.common.lv.world.set(POS[0], y, POS[2], state).unwrap();
    }
}

#[test]
#[ignore = "daily"]
fn a_survival_break_of_a_double_plant_drops_its_loot_from_either_half() {
    // DoublePlantBlock.playerWillDestroy rolls the loot while both halves stand: the tables of
    // tall grass and large ferns check the other half, and playerDestroy drops nothing more.
    with_game(|game| {
        game.with_turn(|game, lp| {
            let scratch = breaking_double_plant_player(game, lp);
            let air = game
                .pack
                .assets
                .registry
                .default_state("minecraft:air")
                .unwrap();
            // (block, tool, drop, count): shears take two of the plant itself, a bare hand
            // takes one sunflower.
            for (block, tool, item, count) in [
                (
                    "minecraft:large_fern",
                    Some("minecraft:shears"),
                    "minecraft:fern",
                    2,
                ),
                (
                    "minecraft:tall_grass",
                    Some("minecraft:shears"),
                    "minecraft:short_grass",
                    2,
                ),
                ("minecraft:sunflower", None, "minecraft:sunflower", 1),
            ] {
                for broken in [POS[1], POS[1] + 1] {
                    place_double_plant(game, lp, block);
                    *game.held_mut(&mut lp.common) = tool.map(|tool| ItemStack::new(tool, 1));
                    lp.common.lv.bodies.items = Default::default();
                    game.break_block(lp, [POS[0], broken, POS[2]]).unwrap();
                    let label = format!("{block}, half at y={broken}");
                    assert_eq!(at(game, lp), air, "{label}: removed");
                    assert_eq!(
                        lp.common.lv.world.block(POS[0], POS[1] + 1, POS[2]),
                        air,
                        "{label}: the other half goes too"
                    );
                    assert_eq!(dropped(game, lp, item), count, "{label}: drops");
                    assert_eq!(
                        lp.common.lv.bodies.items.iter().count(),
                        1,
                        "{label}: stacks"
                    );
                }
            }
            std::fs::remove_dir_all(scratch).unwrap();
        });
    });
}

/// Break the large fern at `POS` with `shears` from the level random's `seed`, and return where
/// its one stack popped and the random's state afterwards.
fn break_large_fern_from_seed(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    shears: ItemStack,
    seed: i64,
) -> ([f64; 3], u64) {
    use sunrise_core::random::RandomSource as _;
    place_double_plant(game, lp, "minecraft:large_fern");
    *game.held_mut(&mut lp.common) = Some(shears);
    lp.common.lv.bodies.items = Default::default();
    lp.common.lv.world.random.get_mut().set_seed(seed);
    game.break_block(lp, POS).unwrap();
    assert_eq!(dropped(game, lp, "minecraft:fern"), 2, "the fern drops");
    let (key, _) = lp.common.lv.bodies.items.iter().next().unwrap();
    let at = lp.common.lv.store.base(key).unwrap().position();
    ([at.x, at.y, at.z], lp.common.lv.world.random.get().state())
}

#[test]
#[ignore = "daily"]
fn a_double_plants_drops_pop_before_the_tool_wears() {
    // DoublePlantBlock.playerWillDestroy drops (popResource's offsets come from the level random)
    // before ServerPlayerGameMode runs mineBlock, where Unbreaking draws from the same random: the
    // stack pops where it does with a plain tool, and the draws of the wear follow it.
    with_game(|game| {
        game.with_turn(|game, lp| {
            let scratch = breaking_double_plant_player(game, lp);
            let mut unbreaking = ItemStack::new("minecraft:shears", 1);
            unbreaking.set_crafting_enchantments(vec![("minecraft:unbreaking".into(), 3)]);
            let (plain_at, plain_after) =
                break_large_fern_from_seed(game, lp, ItemStack::new("minecraft:shears", 1), 4242);
            let (worn_at, worn_after) = break_large_fern_from_seed(game, lp, unbreaking, 4242);
            assert_eq!(
                worn_at, plain_at,
                "Unbreaking's draw comes after the stack's offsets"
            );
            assert_ne!(
                worn_after, plain_after,
                "Unbreaking still draws from the level random after the drop"
            );
            std::fs::remove_dir_all(scratch).unwrap();
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_creative_break_of_a_double_plant_drops_nothing_from_either_half() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            let scratch = breaking_double_plant_player(game, lp);
            assert!(game.run_command(lp, "gamemode creative"));
            lp.common.pl.creative = true;
            let air = game
                .pack
                .assets
                .registry
                .default_state("minecraft:air")
                .unwrap();
            for block in ["minecraft:large_fern", "minecraft:sunflower"] {
                for broken in [POS[1], POS[1] + 1] {
                    place_double_plant(game, lp, block);
                    *game.held_mut(&mut lp.common) = Some(ItemStack::new("minecraft:shears", 1));
                    lp.common.lv.bodies.items = Default::default();
                    game.break_block(lp, [POS[0], broken, POS[2]]).unwrap();
                    let label = format!("{block}, half at y={broken}");
                    assert_eq!(at(game, lp), air, "{label}: removed");
                    assert_eq!(
                        lp.common.lv.world.block(POS[0], POS[1] + 1, POS[2]),
                        air,
                        "{label}: the other half goes too"
                    );
                    assert_eq!(
                        lp.common.lv.bodies.items.iter().count(),
                        0,
                        "{label}: drops"
                    );
                }
            }
            std::fs::remove_dir_all(scratch).unwrap();
        });
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
