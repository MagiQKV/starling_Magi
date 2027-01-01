//! `LevelRef::roll_loot`: one roll of a world pack's loot table, handed back. On the
//! same random state it gives what the engine's own roll in the same context gives,
//! `/loot … fish <table> <pos> <tool>` (whose `loot` path the loot harnesses hold to
//! vanilla 26.3).
use crate::game::{Settings, load_resources};
use mod_api::{Authority, LevelRef};
use std::sync::Arc;
use sunrise_core::{
    geometry::Vec3,
    position::ChunkPos,
    random::{LegacyRandom, LevelRandom, RandomSource as _},
};
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_sim::motion::PlayerMotion;
use {
    sunrise_gameplay::game::functions, sunrise_gameplay_common::game::Options,
    sunrise_gameplay_common::game::Progress, sunrise_gameplay_common::game::execution_role,
};

/// A weighted pool rolled 1 to 3 times (flint 6, iron nuggets 3 with a binomial
/// count that may be 0, a gold nugget 1); a pool behind a 30% chance whose
/// alternatives give a diamond to an iron shovel and coal otherwise; gravel
/// with Fortune's uniform bonus; 40 ender pearls to an iron shovel.
const SIFT: &str = r#"{"type":"minecraft:fishing","pools":[
 {"rolls":{"type":"minecraft:uniform","min":1,"max":3},"entries":[
  {"type":"minecraft:item","name":"minecraft:flint","weight":6,
   "modifier":[{"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":1,"max":4}}]},
  {"type":"minecraft:item","name":"minecraft:iron_nugget","weight":3,
   "modifier":[{"type":"minecraft:set_count","count":{"type":"minecraft:binomial","n":5,"p":0.4}}]},
  {"type":"minecraft:item","name":"minecraft:gold_nugget","weight":1}]},
 {"rolls":1,"condition":{"type":"minecraft:random_chance","chance":0.3},"entries":[
  {"type":"minecraft:alternatives","children":[
   {"type":"minecraft:item","name":"minecraft:diamond",
    "condition":{"type":"minecraft:match_tool","predicate":{"items":"minecraft:iron_shovel"}}},
   {"type":"minecraft:item","name":"minecraft:coal"}]}]},
 {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:gravel",
  "modifier":[{"type":"minecraft:apply_bonus","enchantment":"minecraft:fortune",
   "formula":"minecraft:uniform_bonus_count","parameters":{"bonusMultiplier":1}}]}]},
 {"rolls":1,"condition":{"type":"minecraft:match_tool","predicate":{"items":"minecraft:iron_shovel"}},
  "entries":[{"type":"minecraft:item","name":"minecraft:ender_pearl",
   "modifier":[{"type":"minecraft:set_count","count":40}]}]}]}"#;

/// One flint from 1 to 3 rolls, drawing from its own random sequence.
const SEQUENCE: &str = r#"{"type":"minecraft:fishing","random_sequence":"test:sift_sequence","pools":[
 {"rolls":{"type":"minecraft:uniform","min":1,"max":3},"entries":[{"type":"minecraft:item","name":"minecraft:flint"}]}]}"#;

/// Luck's two readers: a bonus-rolls diamond pool and a coal (weight 1) / emerald (weight 1, quality 3) pool.
const LUCK: &str = r#"{"pools":[
 {"rolls":1,"bonus_rolls":1.5,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]},
 {"rolls":1,"entries":[
  {"type":"minecraft:item","name":"minecraft:coal","weight":1},
  {"type":"minecraft:item","name":"minecraft:emerald","weight":1,"quality":3}]}]}"#;

/// The centre of block 8 100 8, the origin `fish … 8 100 8` gives.
const ORIGIN: [f64; 3] = [8.5, 100.5, 8.5];
const COMMAND_SHOVEL: &str = "minecraft:iron_shovel";
const COMMAND_FORTUNE_SHOVEL: &str =
    r#"minecraft:iron_shovel[minecraft:enchantments={"minecraft:fortune":3}]"#;

fn shovel(fortune: bool) -> ItemStack {
    let mut stack = ItemStack::new("minecraft:iron_shovel", 1);
    if fortune {
        stack.data_mut().enchantments = vec![("minecraft:fortune".into(), 3)];
    }
    stack
}

/// A server game in an open world with the `sift` data pack, and its overworld handle.
fn game<'a>(
    resources: &'a mut Option<Arc<sunrise_gameplay_common::game::Resources>>,
    name: &str,
) -> (sunrise_gameplay::game::ServerGame<'a>, LevelRef) {
    let root = std::path::PathBuf::from(
        std::env::var_os("SUNRISE_TEST_RESOURCES")
            .expect("set SUNRISE_TEST_RESOURCES to prepared resources"),
    );
    game_at(root, resources, name)
}

/// [`game`] on the prepared resources at `root`.
fn game_at<'a>(
    root: std::path::PathBuf,
    resources: &'a mut Option<Arc<sunrise_gameplay_common::game::Resources>>,
    name: &str,
) -> (sunrise_gameplay::game::ServerGame<'a>, LevelRef) {
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let res = resources.insert(loaded.resources);
    let mut server = sunrise_gameplay::game::ServerGame::new(
        res,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    let level = server.with_turn(|server, lp| {
        server.build_registries();
        server.set_allow_commands(true);
        server.native_lifecycle
            .begin_open(Some(Authority::IntegratedServer));
        // The player the command's `@s` is.
        lp.common.pl.player.set_live(PlayerMotion::new(
            server.motion,
            Vec3::new(8.5, 100.0, 8.5),
        ));
        lp.common.lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        lp.common.lv
            .block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(server.run_command(lp, "gamemode survival"));

        let dir = std::env::temp_dir().join(format!("sunrise-roll-loot-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tables = dir.join("datapacks/sift/data/test/loot_table");
        std::fs::create_dir_all(&tables).unwrap();
        std::fs::write(
            dir.join("datapacks/sift/pack.mcmeta"),
            r#"{"pack":{"description":"fixture"}}"#,
        )
        .unwrap();
        std::fs::write(tables.join("sift.json"), SIFT).unwrap();
        std::fs::write(tables.join("sequence.json"), SEQUENCE).unwrap();
        std::fs::write(tables.join("luck.json"), LUCK).unwrap();
        std::fs::write(tables.join("small.json"), r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:ender_pearl","modifier":[{"type":"minecraft:set_count","count":40},{"type":"minecraft:set_components","components":{"minecraft:max_stack_size":8}}]}]}]}"#).unwrap();
        std::fs::write(
            dir.join("datapacks.json"),
            r#"{"enabled":["file/sift"],"disabled":[]}"#,
        )
        .unwrap();
        server.server.session.install_fixture_root(dir);
        let stack = functions::pack_stack(
            &server.server.session.fixture_root_path(),
            &root,
            &sunrise_assets::resource_source::ResourceSource::directory(root.clone()),
            &Default::default(),
            false,
            &[],
            &[],
        );
        server.server.world_tables.0 = server
            .stage_world_tables(lp, &stack, false, &root)
            .unwrap()
            .tables;
        // The command's table argument knows the pack's tables, as after a world opens.
        server.sync_loot_table_ids();

        server.level(lp, "minecraft:overworld").unwrap()
    });
    (server, level)
}

/// The stacks as (item, count, enchantments) lines, empties left out.
fn lines<'a>(stacks: impl IntoIterator<Item = &'a ItemStack>) -> Vec<String> {
    stacks
        .into_iter()
        .filter(|s| s.count > 0)
        .map(|s| {
            let enchantments = s
                .data()
                .map_or(String::new(), |d| format!("{:?}", d.enchantments));
            format!("{} x{} {enchantments}", s.item, s.count)
        })
        .collect()
}

/// What `/loot replace entity @s container.0 fish …` puts in the inventory, in
/// the order the roll gave it.
fn command_roll(
    server: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    table: &str,
    tool: &str,
) -> Vec<String> {
    let _ = server.run_command(lp, "clear @s");
    server.server.chat_capture = Some(Vec::new());
    let ok = server.run_command(
        lp,
        &format!("loot replace entity @s container.0 fish {table} 8 100 8 {tool}"),
    );
    let said: Vec<String> = server
        .server
        .chat_capture
        .take()
        .unwrap_or_default()
        .iter()
        .map(sunrise_game_data::text::Text::plain)
        .collect();
    assert!(ok, "{said:?}");
    lines(lp.common.pl.inventory.iter().take(36).flatten())
}

fn count_of(stacks: &[ItemStack], item: &str) -> Vec<u32> {
    stacks
        .iter()
        .filter(|s| &*s.item == item)
        .map(|s| s.count)
        .collect()
}

#[test]
#[ignore = "daily"]
fn a_roll_is_the_engines_own_roll_for_the_same_seed_and_tool() {
    let mut resources = None;
    let (mut game, level) = game(&mut resources, "same");
    game.with_turn(|game, lp| {
        for (tool, command_tool) in [
            (shovel(false), COMMAND_SHOVEL),
            (shovel(true), COMMAND_FORTUNE_SHOVEL),
            (ItemStack::new("minecraft:stick", 1), "minecraft:stick"),
        ] {
            for seed in 0..64 {
                *lp.common.lv.world.random.get_mut() =
                    LevelRandom::for_level(LegacyRandom::new(seed));
                let rolled = game
                    .level_roll_loot(lp, level, "test:sift", ORIGIN, Some(&tool), None, 0.0)
                    .unwrap();
                let after = lp.common.lv.world.random.get_mut().next_long();
                *lp.common.lv.world.random.get_mut() =
                    LevelRandom::for_level(LegacyRandom::new(seed));
                let by_command = command_roll(game, lp, "test:sift", command_tool);
                assert_eq!(
                    lp.common.lv.world.random.get_mut().next_long(),
                    after,
                    "seed {seed}: the same draws"
                );
                assert_eq!(
                    lines(&rolled),
                    by_command,
                    "seed {seed}, tool {command_tool}"
                );
            }
        }
    })
}

#[test]
#[ignore = "daily"]
fn weighted_pools_conditions_and_functions_roll_as_the_table_says() {
    let mut resources = None;
    let (mut game, level) = game(&mut resources, "table");
    let (shovel, fortune) = (shovel(false), shovel(true));
    let (mut extra_pool, mut picks, mut flint_picks) = (0, 0, 0);
    let mut gravel_counts = std::collections::BTreeSet::new();
    game.with_turn(|game, lp| {
        for seed in 0..400 {
            *lp.common.lv.world.random.get_mut() = LevelRandom::for_level(LegacyRandom::new(seed));
            let with_shovel = game
                .level_roll_loot(lp, level, "test:sift", ORIGIN, Some(&shovel), None, 0.0)
                .unwrap();
            // The weighted pool: 1 to 3 picks, each one stack.
            let flint = count_of(&with_shovel, "minecraft:flint");
            let nuggets = count_of(&with_shovel, "minecraft:iron_nugget");
            let gold = count_of(&with_shovel, "minecraft:gold_nugget");
            assert!(flint.iter().all(|c| (1..=4).contains(c)), "{flint:?}");
            assert!(nuggets.iter().all(|c| (1..=5).contains(c)), "{nuggets:?}");
            assert!(gold.iter().all(|&c| c == 1));
            assert!(flint.len() + nuggets.len() + gold.len() <= 3);
            // A binomial count of 0 gives nothing, so a roll may hold fewer.
            flint_picks += flint.len();
            picks += flint.len() + gold.len();
            // The 30% pool's alternatives: the diamond, as the shovel matches.
            assert!(count_of(&with_shovel, "minecraft:coal").is_empty());
            extra_pool += count_of(&with_shovel, "minecraft:diamond").len();
            // Pearls only to the shovel: 40, split to their stack size.
            assert_eq!(count_of(&with_shovel, "minecraft:ender_pearl"), [16, 16, 8]);
            assert_eq!(
                count_of(&with_shovel, "minecraft:gravel"),
                [1],
                "no Fortune"
            );

            // No tool: no diamond and no pearls; the alternatives give coal.
            let bare = game
                .level_roll_loot(lp, level, "test:sift", ORIGIN, None, None, 0.0)
                .unwrap();
            assert!(count_of(&bare, "minecraft:diamond").is_empty());
            assert!(count_of(&bare, "minecraft:ender_pearl").is_empty());
            assert!(count_of(&bare, "minecraft:coal").iter().all(|&c| c == 1));

            // Fortune III: 1 + nextInt(4) gravel.
            let lucky = game
                .level_roll_loot(lp, level, "test:sift", ORIGIN, Some(&fortune), None, 0.0)
                .unwrap();
            gravel_counts.extend(count_of(&lucky, "minecraft:gravel"));
        }
        assert_eq!(gravel_counts.into_iter().collect::<Vec<_>>(), [1, 2, 3, 4]);
        // 400 rolls: about 120 pass the 30% pool, and flint is 6 of the 7 weights
        // of the picks that aren't iron nuggets (whose count can be 0).
        assert!((90..=150).contains(&extra_pool), "{extra_pool}");
        let share = flint_picks as f64 / picks as f64;
        assert!((0.8..0.92).contains(&share), "{share}");
    });
}

#[test]
#[ignore = "daily"]
fn a_table_with_a_random_sequence_draws_from_it_not_the_level() {
    let mut resources = None;
    let (mut game, level) = game(&mut resources, "sequence");
    game.with_turn(|game, lp| {
        let sequences = game.server.rand_sequences.clone();
        *lp.common.lv.world.random.get_mut() = LevelRandom::for_level(LegacyRandom::new(7));
        let rolled = game
            .level_roll_loot(lp, level, "test:sequence", ORIGIN, None, None, 0.0)
            .unwrap();
        assert_eq!(
            lp.common.lv.world.random.get_mut().next_long(),
            LegacyRandom::new(7).next_long(),
            "the level's random is untouched"
        );
        let n: u32 = rolled.iter().map(|s| s.count).sum();
        assert!((1..=3).contains(&n));
        // The command draws from the same sequence, from where it was.
        game.server.rand_sequences = sequences;
        assert_eq!(
            lines(&rolled),
            command_roll(game, lp, "test:sequence", "minecraft:stick")
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_missing_table_and_a_stale_handle_are_none() {
    let mut resources = None;
    let (mut game, level) = game(&mut resources, "none");
    game.with_turn(|game, lp| {
        assert_eq!(
            game.level_roll_loot(lp, level, "test:nothing_here", ORIGIN, None, None, 0.0),
            None
        );
        // A handle of an earlier open.
        game.native_lifecycle
            .begin_open(Some(Authority::IntegratedServer));
        assert_eq!(
            game.level_roll_loot(lp, level, "test:sift", ORIGIN, None, None, 0.0),
            None
        );
        let level = game.level(lp, "minecraft:overworld").unwrap();
        assert!(
            game.level_roll_loot(lp, level, "test:sift", ORIGIN, None, None, 0.0)
                .is_some()
        );
    });
}

/// `withLuck` reaches `bonus_rolls` and `quality` as in a fishing catch: luck 2 rolls 4 diamonds and weighs the emerald 7 against the coal's 1.
#[test]
#[ignore = "daily"]
fn luck_reaches_bonus_rolls_and_entry_quality() {
    let mut resources = None;
    let root = crate::prepared_test_root::prepared_root(&[]);
    let (mut server, level) = game_at(root, &mut resources, "luck");
    server.with_turn(|server, lp| {
        for seed in 0..48 {
            *lp.common.lv.world.random.get_mut() = LevelRandom::for_level(LegacyRandom::new(seed));
            let none = server
                .level_roll_loot(lp, level, "test:luck", ORIGIN, None, None, 0.0)
                .unwrap();
            let after = lp.common.lv.world.random.get_mut().next_long();
            *lp.common.lv.world.random.get_mut() = LevelRandom::for_level(LegacyRandom::new(seed));
            assert_eq!(
                lines(&none),
                command_roll(server, lp, "test:luck", "minecraft:stick"),
                "seed {seed}: luck 0 is the roll without luck"
            );
            assert_eq!(
                lp.common.lv.world.random.get_mut().next_long(),
                after,
                "seed {seed}"
            );
            assert_eq!(count_of(&none, "minecraft:diamond").len(), 1);

            *lp.common.lv.world.random.get_mut() = LevelRandom::for_level(LegacyRandom::new(seed));
            let lucky = server
                .level_roll_loot(lp, level, "test:luck", ORIGIN, None, None, 2.0)
                .unwrap();
            assert_eq!(
                count_of(&lucky, "minecraft:diamond").len(),
                4,
                "seed {seed}"
            );
            let emerald = LegacyRandom::new(seed).next_int_bound(8).unwrap() >= 1;
            let item = if emerald {
                "minecraft:emerald"
            } else {
                "minecraft:coal"
            };
            assert_eq!(count_of(&lucky, item).len(), 1, "seed {seed}");
            // Bad luck takes the bonus off, and a quality that weighs nothing leaves the coal.
            *lp.common.lv.world.random.get_mut() = LevelRandom::for_level(LegacyRandom::new(seed));
            let unlucky = server
                .level_roll_loot(lp, level, "test:luck", ORIGIN, None, None, -1.0)
                .unwrap();
            assert!(
                count_of(&unlucky, "minecraft:diamond").is_empty(),
                "seed {seed}"
            );
            assert_eq!(names_of(&unlucky), ["minecraft:coal"], "seed {seed}");
        }
    });
}

fn names_of(stacks: &[ItemStack]) -> Vec<&str> {
    stacks.iter().map(|s| &*s.item).collect()
}

#[test]
#[ignore = "daily"]
fn component_stack_capacity_is_preserved_on_every_split() {
    let mut resources = None;
    let (mut game, level) = game(&mut resources, "component-split");
    game.with_turn(|game, lp| {
        let stacks = game
            .level_roll_loot(lp, level, "test:small", ORIGIN, None, None, 0.0)
            .unwrap();
        assert_eq!(count_of(&stacks, "minecraft:ender_pearl"), [8, 8, 8, 8, 8]);
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::command_registries::CommandRegistriesGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
