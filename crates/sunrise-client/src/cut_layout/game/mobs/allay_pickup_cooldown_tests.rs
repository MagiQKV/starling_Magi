//! An allay saves and loads its item pickup cooldown memory
//! (`item_pickup_cooldown_ticks`, `{value: …}`), which `AllayAi` sets to 60 when
//! it throws an item (tools/test_allay_pickup_cooldown_parity.py measures the
//! same on vanilla 26.3).
use std::sync::Arc;
use sunrise_core::nbt::Tag;
use sunrise_core::position::ChunkPos;
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::allay;
use sunrise_sim::store::key::EntityKey;
use {
    crate::game::*,
    sunrise_gameplay_common::game::{Options, Progress, execution_role},
};

const SUPPLIED: &str = "00006096-0000-0000-0000-000000000001";

fn game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> sunrise_gameplay::game::ServerGame<'a> {
    let root = std::path::PathBuf::from(
        std::env::var_os("SUNRISE_TEST_RESOURCES")
            .expect("set SUNRISE_TEST_RESOURCES to prepared resources"),
    );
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
        lp.common.load_ticking_neighbourhood(0, 0);
        for command in [
            "forceload add 0 0",
            "fill 0 99 0 15 99 15 stone",
            "tick freeze",
            "summon allay 4.5 101 8.5 {PersistenceRequired:1b,NoGravity:1b,UUID:[I;24726,0,0,1],Brain:{memories:{\"minecraft:item_pickup_cooldown_ticks\":{value:30}}}}",
        ] {
            assert!(game.run_command(lp, command), "{command}");
        }
    });
    game
}

/// The live entity `id` names in this level.
fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

fn index(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> EntityKey {
    match game.target_with_uuid(lp, sunrise_sim::save::uuid_from_text(SUPPLIED).unwrap()) {
        Some(sunrise_gameplay_common::game::commands_common::Target::Mob(id)) => {
            entity_key(lp, id).unwrap()
        }
        other => panic!("{other:?}"),
    }
}

fn saved(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    key: EntityKey,
) -> Option<Tag> {
    game.mob_tree_nbt(lp, key)
        .get("Brain")
        .and_then(|b| b.get("memories"))
        .and_then(|m| m.get("minecraft:item_pickup_cooldown_ticks"))
        .cloned()
}

#[test]
#[ignore = "daily"]
fn an_allay_keeps_its_item_pickup_cooldown_memory() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        let key = index(game, lp);
        // The supplied memory is loaded into the pickup cooldown and saved back.
        assert_eq!(
            allay::pickup_cooldown(lp.common.lv.bodies.mobs.get(key).unwrap()),
            Some(30),
            "loaded"
        );
        assert_eq!(
            saved(game, lp, key),
            Some(Tag::compound([("value", Tag::Int(30))])),
            "saved"
        );
        // It counts down with the allay's ticks.
        for _ in 0..10 {
            assert!(game.run_command(lp, "tick step 1"));
            game.tick_server(lp, false).unwrap();
        }
        assert_eq!(
            saved(game, lp, key),
            Some(Tag::compound([("value", Tag::Int(20))])),
            "after 10 ticks"
        );
        // CountDownCooldownTicks: the memory reaches 0 and is erased a tick later
        // (`stop`).
        step(game, lp, 20);
        assert_eq!(
            saved(game, lp, key),
            Some(Tag::compound([("value", Tag::Int(0))])),
            "at 0"
        );
        step(game, lp, 1);
        assert_eq!(saved(game, lp, key), None, "erased the tick after");
    });
}

#[test]
#[ignore = "daily"]
fn pickup_cooldown_saves_the_full_integer_value() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        let key = index(game, lp);
        assert!(game.run_command(
            lp,
            &format!("item replace entity {SUPPLIED} weapon.mainhand with minecraft:diamond 1")
        ));
        for ticks in [i32::MIN, -1, 0, 1, i32::MAX] {
            allay::set_pickup_cooldown(lp.common.lv.bodies.mobs.get_mut(key).unwrap(), Some(ticks));
            assert!(
                !lp.common
                    .lv
                    .bodies
                    .mobs
                    .get(key)
                    .unwrap()
                    .can_pick_up_loot(),
                "memory present at {ticks}"
            );
            assert_eq!(
                saved(game, lp, key),
                Some(Tag::compound([("value", Tag::Int(ticks))])),
                "saved {ticks}"
            );
            let tag = game.mob_tree_nbt(lp, key);
            let loaded = sunrise_sim::entity_nbt::mob_from_nbt(
                &tag,
                game.res.mob_types(),
                lp.common.lv.store.base(key).unwrap().id.get(),
                None,
            )
            .unwrap();
            assert_eq!(
                allay::pickup_cooldown(&loaded.1),
                Some(ticks),
                "loaded {ticks}"
            );
        }
        allay::set_pickup_cooldown(lp.common.lv.bodies.mobs.get_mut(key).unwrap(), None);
        assert!(
            lp.common
                .lv
                .bodies
                .mobs
                .get(key)
                .unwrap()
                .can_pick_up_loot(),
            "memory erased"
        );
    });
}

// Added controls (after the frozen baseline above).
fn step(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ticks: u32,
) {
    for _ in 0..ticks {
        assert!(game.run_command(lp, "tick step 1"));
        game.tick_server(lp, false).unwrap();
    }
}

/// The saved key follows the model: none without a cooldown (no raw memory,
/// or a raw one the model has since ended), the value a throw sets, the same
/// value after a save and load, and a NoAI allay keeps its value (no Brain tick).
#[test]
#[ignore = "daily"]
fn the_saved_pickup_cooldown_follows_the_model() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        assert!(game.run_command(
            lp,
            "summon allay 10.5 101 8.5 {PersistenceRequired:1b,NoGravity:1b,UUID:[I;24726,0,0,3]}"
        ));
        assert!(game.run_command(
            lp,
            "summon allay 7.5 101 8.5 {NoAI:1b,PersistenceRequired:1b,NoGravity:1b,UUID:[I;24726,0,0,2],Brain:{memories:{\"minecraft:item_pickup_cooldown_ticks\":{value:30}}}}"
        ));
        let at = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                  lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                  tail: u32| match game
            .target_with_uuid(lp, [24726, 0, 0, tail as i32])
        {
            Some(sunrise_gameplay_common::game::commands_common::Target::Mob(id)) => {
                entity_key(lp, id).unwrap()
            }
            other => panic!("{other:?}"),
        };
        // No raw memory, no cooldown: no key.
        let plain = at(game, lp, 3);
        assert_eq!(saved(game, lp, plain), None, "no raw memory");
        // A loaded memory the model has ended: no key (the raw copy is not echoed).
        let supplied = index(game, lp);
        allay::set_pickup_cooldown(lp.common.lv.bodies.mobs.get_mut(supplied).unwrap(), None);
        assert_eq!(saved(game, lp, supplied), None, "stale raw memory");
        // A model mutation, as a throw does (`allays.rs`): saved with its value.
        allay::set_pickup_cooldown(lp.common.lv.bodies.mobs.get_mut(plain).unwrap(), Some(60));
        let tag = saved(game, lp, plain);
        assert_eq!(
            tag,
            Some(Tag::compound([("value", Tag::Int(60))])),
            "a throw"
        );
        // Saved and loaded again: the same value.
        let whole = game.mob_tree_nbt(lp, plain);
        let reloaded =
            sunrise_sim::entity_nbt::mob_from_nbt(&whole, game.res.mob_types(), 99, None).unwrap();
        assert_eq!(
            allay::pickup_cooldown(&reloaded.1),
            Some(60),
            "load after save"
        );
        // NoAI: no Brain tick, the value stays.
        let frozen = at(game, lp, 2);
        step(game, lp, 5);
        assert_eq!(
            saved(game, lp, frozen),
            Some(Tag::compound([("value", Tag::Int(30))])),
            "NoAI keeps it"
        );
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
