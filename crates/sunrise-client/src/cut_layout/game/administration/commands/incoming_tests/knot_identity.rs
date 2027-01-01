//! The identity of a natural fence knot (`LeashFenceKnotEntity`): the tie
//! makes one real entity, with one id and one UUID, which commands and a
//! hosted server's tracker both name. Two leads on one fence share it, a
//! knot made again after its last lead went is a new entity, and the same
//! fence position in another level is another knot.
use std::sync::Arc;
use sunrise_core::position::ChunkPos;
use sunrise_level::chunk::Chunk;
use sunrise_sim::{mobs::leash::Holder, motion::PlayerMotion, store::key::EntityKey};
use {
    crate::game::*,
    sunrise_gameplay_common::game::{Dim, Options, Progress, Vec3},
};

pub(crate) const PIG: &str = "0000609a-0000-0000-0000-000000000001";
pub(crate) const OTHER_PIG: &str = "0000609a-0000-0000-0000-000000000003";
pub(crate) const AT_FENCE: &str =
    "@e[type=minecraft:leash_knot,x=8.5,y=201.375,z=0.5,distance=..0.001]";

pub(crate) fn game<'a>(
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
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role =
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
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
        for x in 0..2 {
            lp.common
                .lv
                .world
                .chunks
                .insert((x, 0), Arc::new(Chunk::empty(x, 0)));
            lp.common
                .lv
                .block_ticks
                .add_empty_chunk(ChunkPos::new(x, 0))
                .unwrap();
        }
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(12.5, 201.0, 2.5)));
        for command in [
            "forceload add 0 0 31 15",
            "fill 0 200 0 31 200 15 stone",
            "tick freeze",
            "setblock 8 201 0 oak_fence",
        ] {
            assert!(game.run_command(lp, command), "{command}");
        }
    });
    game
}

pub(crate) fn summon_pig(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    n: i32,
    x: f64,
) {
    let command = format!(
        "summon pig {x} 201 0.5 {{NoAI:1b,PersistenceRequired:1b,NoGravity:1b,leash:[I;8,201,0],UUID:[I;24730,0,0,{n}]}}"
    );
    assert!(game.run_command(lp, &command), "{command}");
}

pub(crate) fn step(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    assert!(game.run_command(lp, "tick step 1"));
    game.tick_server(lp, false).unwrap();
}

pub(crate) fn mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    uuid: &str,
) -> EntityKey {
    match game.target_with_uuid(lp, sunrise_sim::save::uuid_from_text(uuid).unwrap()) {
        Some(super::Target::Mob(id)) => {
            sunrise_gameplay_common::game::commands_common::entity_key_of(&lp.common.lv.store, id)
                .unwrap()
        }
        other => panic!("{other:?}"),
    }
}

/// The knots the level in place's selectors list, by entity id.
pub(crate) fn knots(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> Vec<u32> {
    game.level_candidates(lp, false)
        .into_iter()
        .filter_map(|t| match t {
            super::Target::Knot(id) => Some(id),
            _ => None,
        })
        .collect()
}

/// The UUID `/data` reads from the one knot of the level in place.
pub(crate) fn knot_uuid(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> [i32; 4] {
    let [id] = knots(game, lp)[..] else {
        panic!("one knot: {:?}", knots(game, lp));
    };
    let target = super::Target::Knot(id);
    match game
        .command_target_nbt(lp, target)
        .and_then(|t| t.get("UUID").cloned())
    {
        Some(sunrise_core::nbt::Tag::IntArray(v)) => [v[0], v[1], v[2], v[3]],
        other => panic!("{other:?}"),
    }
}

#[test]
#[ignore = "daily"]
fn two_leads_on_one_fence_share_one_knot() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        summon_pig(game, lp, 1, 16.5);
        summon_pig(game, lp, 3, 4.5);
        step(game, lp);
        for uuid in [PIG, OTHER_PIG] {
            let i = mob(game, lp, uuid);
            assert_eq!(
                lp.common.lv.bodies.mobs.get(i).unwrap().extra.leash,
                Some(Holder::Knot([8, 201, 0]))
            );
        }
        assert_eq!(knots(game, lp).len(), 1);
        assert!(game.run_command(lp, &format!("execute if entity {AT_FENCE}")));
        // One lead goes: the knot stays the same entity.
        let id = knots(game, lp)[0];
        let uuid = knot_uuid(game, lp);
        let other = mob(game, lp, OTHER_PIG);
        let other = lp.common.lv.store.base(other).unwrap().id.get();
        game.break_leash(lp, other, false, false);
        assert_eq!(knots(game, lp), [id]);
        assert_eq!(knot_uuid(game, lp), uuid);
    });
}

#[test]
#[ignore = "daily"]
fn a_knot_tied_again_after_its_last_lead_is_a_new_entity() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        summon_pig(game, lp, 1, 13.5);
        step(game, lp);
        let first = knots(game, lp)[0];
        let first_uuid = knot_uuid(game, lp);
        let pig = mob(game, lp, PIG);
        let pig = lp.common.lv.store.base(pig).unwrap().id.get();
        game.break_leash(lp, pig, false, false);
        assert!(knots(game, lp).is_empty(), "no lead holds it: gone");
        assert!(!game.run_command(lp, &format!("execute if entity {AT_FENCE}")));
        // The player leads the pig and ties it to the fence again.
        assert!(game.run_command(lp, "item replace entity @s weapon.mainhand with lead"));
        let i = mob(game, lp, PIG);
        assert!(game.interact_leash(lp, i, "minecraft:lead"));
        assert!(game.use_knot(lp, [8, 201, 0], false));
        let i = mob(game, lp, PIG);
        assert_eq!(
            lp.common.lv.bodies.mobs.get(i).unwrap().extra.leash,
            Some(Holder::Knot([8, 201, 0]))
        );
        let [second] = knots(game, lp)[..] else {
            panic!("{:?}", knots(game, lp));
        };
        assert_ne!(second, first, "a new entity id");
        assert_ne!(knot_uuid(game, lp), first_uuid, "a new UUID");
    });
}

#[test]
#[ignore = "daily"]
fn the_same_fence_position_in_another_level_is_another_knot() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {let _ = (lp.common.lv.dim() != Dim::Nether
        && !game.common.options.execution_role.is_client())
    .then_some(lp.common.lv.dim())
    .filter(|_| game.set_root_dim(lp, Dim::Nether).is_ok());
    assert_eq!(lp.common.lv.dim(), Dim::Nether);
    for x in 0..2 {
        lp.common.lv
            .world
            .chunks
            .insert((x, 0), Arc::new(Chunk::empty(x, 0)));
        let _ = lp.common.lv.block_ticks.add_empty_chunk(ChunkPos::new(x, 0));
    }
    for command in [
        "forceload add 0 0 31 15",
        "fill 0 200 0 31 200 15 stone",
        "setblock 8 201 0 oak_fence",
        "summon pig 16.5 201 0.5 {NoAI:1b,PersistenceRequired:1b,NoGravity:1b,leash:[I;8,201,0],UUID:[I;24730,0,0,5]}",
    ] {
        assert!(game.run_command(lp, command), "{command}");
    }
    let _ = (lp.common.lv.dim() != Dim::Overworld && !game.common.options.execution_role.is_client())
        .then_some(lp.common.lv.dim())
        .filter(|_| game.set_root_dim(lp, Dim::Overworld).is_ok());
    assert_eq!(lp.common.lv.dim(), Dim::Overworld);
    summon_pig(game, lp, 1, 16.5);
    step(game, lp);
    // The server tick leaves its first active level in place (the Nether, whose chunks are
    // forced), not the one the test was in: name the Overworld again before reading its knot.
    let _ = (lp.common.lv.dim() != Dim::Overworld && !game.common.options.execution_role.is_client())
        .then_some(lp.common.lv.dim())
        .filter(|_| game.set_root_dim(lp, Dim::Overworld).is_ok());
    assert_eq!(lp.common.lv.dim(), Dim::Overworld);
    let here = knots(game, lp);
    let _ = (lp.common.lv.dim() != Dim::Nether && !game.common.options.execution_role.is_client())
        .then_some(lp.common.lv.dim())
        .filter(|_| game.set_root_dim(lp, Dim::Nether).is_ok());
    let there = knots(game, lp);
    let _ = (lp.common.lv.dim() != Dim::Overworld && !game.common.options.execution_role.is_client())
        .then_some(lp.common.lv.dim())
        .filter(|_| game.set_root_dim(lp, Dim::Overworld).is_ok());
    let ([here], [there]) = (&here[..], &there[..]) else {
        panic!("one knot in each level: {here:?} {there:?}");
    };
    let (here, there) = (*here, *there);
    assert_ne!(here, there, "two entities");
    assert_ne!(sunrise_gameplay_common::game::commands_common::entity_uuid_of(&lp.common.lv.store, here), None);
    // Each level's selector finds its own knot, by its own UUID (a selector
    // with a position looks in the source's level only).
    let uuid_here = knot_uuid(game, lp);
    assert!(game.run_command(lp, &format!(
        "execute in minecraft:the_nether if entity {AT_FENCE}"
    )));
    let nether = format!(
        "execute in minecraft:the_nether if entity @e[type=minecraft:leash_knot,x=8.5,y=201.375,z=0.5,distance=..0.001,nbt={{UUID:[I;{},{},{},{}]}}]",
        uuid_here[0], uuid_here[1], uuid_here[2], uuid_here[3]
    );
    assert!(
        !game.run_command(lp, &nether),
        "the overworld knot is not the nether's"
    );});
}

#[test]
#[ignore = "daily"]
fn commands_that_would_move_or_remove_a_natural_knot_fail() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        summon_pig(game, lp, 1, 16.5);
        step(game, lp);
        let id = knots(game, lp)[0];
        for command in [
            format!("kill {AT_FENCE}"),
            format!("tp {AT_FENCE} 20 201 4"),
            format!("teleport {AT_FENCE} ~ ~1 ~"),
            format!("rotate {AT_FENCE} 90 0"),
            format!("tag {AT_FENCE} add moved"),
            format!("spreadplayers 16 8 0 2 false {AT_FENCE}"),
            format!("data merge entity {AT_FENCE} {{Invulnerable:1b}}"),
        ] {
            assert!(!game.run_command(lp, &command), "{command}");
        }
        assert_eq!(knots(game, lp), [id], "the knot is still there");
        let i = mob(game, lp, PIG);
        assert_eq!(
            lp.common.lv.bodies.mobs.get(i).unwrap().extra.leash,
            Some(Holder::Knot([8, 201, 0]))
        );
        let at = sunrise_sim::mobs::leash::knot_state([8, 201, 0]).position;
        assert_eq!(
            game.target_position(lp, super::Target::Knot(id)),
            Some([at.x, at.y, at.z])
        );
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
