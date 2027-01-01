//! A mob's hurt cooldown (`LivingEntity.damageCooldownTime`) is not saved, and
//! a `/data` edit keeps it; `invulnerable_time` is `Entity.invulnerableTime`,
//! another field (tools/test_invulnerable_time_parity.py measures the same on
//! vanilla 26.3).
use crate::game::load_resources;
use crate::settings::Settings;
use std::sync::Arc;
use sunrise_core::position::ChunkPos;
use sunrise_gameplay_common::game::commands_common::entity_key_of;
use sunrise_gameplay_common::game::{Options, Progress, execution_role};
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::mob_synced_ref;
use sunrise_sim::store::key::EntityKey;

const EDIT: &str = "00006095-0000-0000-0000-000000000002";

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
    game.with_turn(|game, lp| {game.build_registries();
    game.set_allow_commands(true);
    lp.common.lv
        .world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    lp.common.lv
        .block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    lp.common.load_ticking_neighbourhood(0, 0);
    for command in [
        "forceload add 0 0",
        "fill 0 99 0 15 99 15 stone",
        "tick freeze",
        "summon pig 8.5 100 4.5 {NoAI:1b,PersistenceRequired:1b,Health:20f,attributes:[{id:\"minecraft:max_health\",base:20d}],UUID:[I;24725,0,0,2]}",
    ] {
        assert!(game.run_command(lp, command), "{command}");
    }});
    game
}

fn health(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> f32 {
    let target = game
        .target_with_uuid(lp, sunrise_sim::save::uuid_from_text(EDIT).unwrap())
        .unwrap();
    match target {
        sunrise_gameplay_common::game::commands_common::Target::Mob(id) => {
            let key = entity_key_of(&lp.common.lv.store, id).unwrap();
            mob_synced_ref(&lp.common.lv.store, key).unwrap().health()
        }
        other => panic!("{other:?}"),
    }
}

#[test]
#[ignore = "daily"]
fn a_hurt_cooldown_survives_an_edit_and_is_not_saved() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        assert!(game.run_command(lp, &format!("damage {EDIT} 2 minecraft:generic")));
        assert_eq!(health(game, lp), 18.0, "the hit");
        for _ in 0..4 {
            assert!(game.run_command(lp, "tick step 1"));
            game.tick_server(lp, false).unwrap();
        }
        // An unrelated edit during the cooldown keeps it: an equal hit does nothing,
        // a stronger one deals only the difference.
        assert!(game.run_command(
            lp,
            &format!("data merge entity {EDIT} {{CustomName:\"edited\"}}")
        ));
        let _ = game.run_command(lp, &format!("damage {EDIT} 2 minecraft:generic"));
        assert_eq!(health(game, lp), 18.0, "an equal hit during the cooldown");
        assert!(game.run_command(lp, &format!("damage {EDIT} 4 minecraft:generic")));
        assert_eq!(
            health(game, lp),
            16.0,
            "a stronger hit deals the difference"
        );
        // The cooldown is not part of the saved entity.
        assert!(
            !game.run_command(
                lp,
                &format!("execute if data entity {EDIT} invulnerable_time")
            ),
            "a hurt cooldown is not saved as invulnerable_time"
        );
    });
}

// Added controls (after the frozen baseline above): the two fields.
use sunrise_core::nbt::Tag;

fn mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> EntityKey {
    match game.target_with_uuid(lp, sunrise_sim::save::uuid_from_text(EDIT).unwrap()) {
        Some(sunrise_gameplay_common::game::commands_common::Target::Mob(id)) => {
            entity_key_of(&lp.common.lv.store, id).unwrap()
        }
        other => panic!("{other:?}"),
    }
}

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

/// The hurt cooldown and `invulnerable_time` are independent: a hit sets only
/// the cooldown; a loaded `invulnerable_time` sets only its own field, makes
/// the (NoAI) mob refuse a hit while above 0, counts down each stepped tick,
/// is saved only while above 0, and is not passed by a stronger hit, but is
/// by `/kill` (`#bypasses_invulnerability`).
#[test]
#[ignore = "daily"]
fn the_hurt_cooldown_and_invulnerable_time_are_separate_fields() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        let i = mob(game, lp);
        // A hit: the cooldown only.
        assert!(game.run_command(lp, &format!("damage {EDIT} 2 minecraft:generic")));
        assert_eq!(
            (
                lp.common.lv.bodies.mobs.get(i).unwrap().invulnerable,
                lp.common.lv.bodies.mobs.get(i).unwrap().invulnerable_time
            ),
            (20, 0),
            "a hit"
        );
        assert_eq!(
            game.mob_tree_nbt(lp, i).get("invulnerable_time"),
            None,
            "the cooldown is not saved"
        );
        // A loaded value: its own field only; the cooldown stays as it was.
        assert!(game.run_command(
            lp,
            &format!("data merge entity {EDIT} {{invulnerable_time:3}}")
        ));
        let i = mob(game, lp);
        assert_eq!(
            (
                lp.common.lv.bodies.mobs.get(i).unwrap().invulnerable,
                lp.common.lv.bodies.mobs.get(i).unwrap().invulnerable_time
            ),
            (20, 3),
            "both positive"
        );
        assert_eq!(
            game.mob_tree_nbt(lp, i).get("invulnerable_time"),
            Some(&Tag::Int(3)),
            "saved while above 0"
        );
        // Both positive: even a stronger hit is refused (the cooldown alone would let 2 through).
        assert!(!game.run_command(lp, &format!("damage {EDIT} 4 minecraft:generic")));
        assert_eq!(
            mob_synced_ref(&lp.common.lv.store, i).unwrap().health(),
            18.0,
            "refused while invulnerable_time > 0"
        );
        // The NoAI mob's invulnerable_time counts down with the ticks, then ends.
        step(game, lp, 1);
        assert_eq!(
            (
                lp.common.lv.bodies.mobs.get(i).unwrap().invulnerable,
                lp.common.lv.bodies.mobs.get(i).unwrap().invulnerable_time
            ),
            (19, 2),
            "one tick"
        );
        step(game, lp, 2);
        assert_eq!(
            lp.common.lv.bodies.mobs.get(i).unwrap().invulnerable_time,
            0,
            "expired"
        );
        assert_eq!(
            game.mob_tree_nbt(lp, i).get("invulnerable_time"),
            None,
            "not saved at 0"
        );
        // At 0 the cooldown rules alone: a stronger hit deals the difference.
        assert!(game.run_command(lp, &format!("damage {EDIT} 4 minecraft:generic")));
        assert_eq!(
            mob_synced_ref(&lp.common.lv.store, i).unwrap().health(),
            16.0,
            "the cooldown alone"
        );
        // A bypassing source passes invulnerable_time.
        assert!(game.run_command(
            lp,
            &format!("data merge entity {EDIT} {{invulnerable_time:100}}")
        ));
        assert!(
            game.run_command(lp, &format!("kill {EDIT}")),
            "#bypasses_invulnerability"
        );
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
