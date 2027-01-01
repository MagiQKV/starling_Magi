use std::sync::Arc;
use sunrise_core::position::ChunkPos;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_gameplay_common::game::creatures::{BlockPos, Vec3, Who};
use sunrise_level::chunk::Chunk;
use sunrise_sim::motion::PlayerMotion;
use {
    crate::game::load_resources, crate::settings::Settings, sunrise_gameplay_common::game::Options,
    sunrise_gameplay_common::game::Progress,
};
fn entity_key(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> Option<sunrise_sim::store::key::EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}
pub(crate) fn with_game(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
    let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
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
    options.game_dir = Some(
        std::path::PathBuf::from(std::env::var_os("SUNRISE_HOME").unwrap())
            .join(format!("h116-{:?}", std::thread::current().id())),
    );
    options.execution_role =
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = sunrise_gameplay::game::ServerGame::new(
        &loaded.resources,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    game.with_turn(|game, lp| {
        game.native_lifecycle
            .begin_open(Some(mod_api::Authority::IntegratedServer));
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
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(2.5, 200.0, 2.5)));
        lp.common.pl.creative = true;
        assert!(game.run_command(lp, "forceload add 0 0"));
        assert!(game.run_command(lp, "tick freeze"));
        assert!(game.run_command(lp, "fill 0 198 0 15 199 15 stone"));
    });
    test(&mut game);
}

pub(crate) fn source(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    x: i32,
    z: i32,
    block: &str,
) {
    assert!(lp.common.lv.world.chunks.contains_key(&(0, 0)));
    assert!(game.run_command(lp, &format!("setblock {x} 199 {z} end_stone strict")));
    assert!(game.run_command(lp, &format!("setblock {x} 200 {z} {block} strict")));
    assert!(game.run_command(lp, &format!("execute if block {x} 199 {z} end_stone")));
}
pub(crate) fn launch(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    kind: &str,
    n: i32,
    x: i32,
    z: i32,
    owner: bool,
) -> u32 {
    let own = if owner { ",Owner:[I;116,0,0,99]" } else { "" };
    assert!(game.run_command(lp, &format!("summon {kind} {x}.5 202.5 {z}.5 {{UUID:[I;116,0,0,{n}],NoGravity:1b,Motion:[0d,-2d,0d]{own}}}")));
    let key = lp
        .common
        .lv
        .store
        .by_uuid(sunrise_sim::store::base::uuid_to_u128([116, 0, 0, n]))
        .and_then(sunrise_sim::store::occupant::ServerOccupant::entity_key)
        .unwrap();
    let base = lp.common.lv.store.base(key).unwrap();
    let p = lp.common.lv.bodies.projectiles.get(key).unwrap();
    assert_eq!(p.kind.id(), format!("minecraft:{kind}"));
    assert_eq!(
        base.position(),
        Vec3::new(x as f64 + 0.5, 202.5, z as f64 + 0.5)
    );
    assert_eq!(base.velocity, Vec3::new(0.0, -2.0, 0.0));
    assert!(p.no_gravity);
    assert_eq!(
        p.owner_ref
            .map(|owner| sunrise_sim::store::base::u128_to_uuid(owner.uuid())),
        owner.then_some([116, 0, 0, 99])
    );
    if owner {
        assert!(matches!(p.owner, Some(Who::Mob(_))));
    }
    base.id.get()
}
fn live_items(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> Vec<&sunrise_sim::entities::ItemEntity> {
    lp.common
        .lv
        .bodies
        .items
        .iter()
        .filter(|(key, _)| {
            lp.common
                .lv
                .store
                .base(*key)
                .is_some_and(|base| !base.is_removed())
        })
        .map(|(_, item)| item)
        .collect()
}
pub(crate) fn dropped(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    item: &str,
) {
    let items = live_items(lp);
    assert_eq!(items.len(), 1, "actual unfiltered item collection");
    assert_eq!(&*items[0].stack.item, item);
    assert_eq!(items[0].stack.count, 1);
}
#[test]
#[ignore = "daily"]
fn a_registered_arrow_collision_keeps_the_actual_projectile_for_chorus_loot() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            source(game, lp, 4, 4, "chorus_flower");
            assert!(live_items(lp).is_empty());
            let id = launch(game, lp, "arrow", 1, 4, 4, false);
            game.tick_projectiles(lp).unwrap();
            assert!(
                game.run_command(lp, "execute if block 4 200 4 air"),
                "actual collision broke the source"
            );
            assert!(
                lp.common
                    .lv
                    .bodies
                    .projectiles
                    .get(entity_key(lp, id).unwrap())
                    .unwrap()
                    .arrow
                    .as_ref()
                    .unwrap()
                    .in_ground
            );
            dropped(game, lp, "minecraft:chorus_flower");
        });
    });
}
#[test]
#[ignore = "daily"]
fn a_registered_snowball_collision_keeps_the_actual_projectile_for_chorus_loot() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            source(game, lp, 4, 4, "chorus_flower");
            let id = launch(game, lp, "snowball", 2, 4, 4, false);
            game.tick_projectiles(lp).unwrap();
            assert!(game.run_command(lp, "execute if block 4 200 4 air"));
            assert!(
                entity_key(lp, id)
                    .and_then(|key| lp.common.lv.bodies.projectiles.get(key))
                    .is_none()
            );
            dropped(game, lp, "minecraft:chorus_flower");
        });
    });
}
#[test]
#[ignore = "daily"]
fn denied_hits_other_blocks_and_direct_destroy_keep_their_drop_contracts() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            source(game, lp, 4, 4, "chorus_flower");
            assert!(game.run_command(lp, "gamerule projectiles_can_break_blocks false"));
            launch(game, lp, "arrow", 3, 4, 4, false);
            game.tick_projectiles(lp).unwrap();
            assert!(game.run_command(lp, "execute if block 4 200 4 chorus_flower"));
            assert!(live_items(lp).is_empty());
            assert!(game.run_command(lp, "gamerule projectiles_can_break_blocks true"));
            assert!(
                game.ui
                    .rules
                    .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING)
            );
            assert!(game.run_command(lp, "gamerule mob_griefing"));
            assert!(game.run_command(
                lp,
                "summon pig 12.5 200 12.5 {UUID:[I;116,0,0,99],NoAI:1b,NoGravity:1b,Health:10f}"
            ));
            source(game, lp, 8, 4, "chorus_flower");
            launch(game, lp, "arrow", 4, 8, 4, true);
            game.tick_projectiles(lp).unwrap();
            assert!(game.run_command(lp, "execute if block 8 200 4 chorus_flower"));
            assert!(live_items(lp).is_empty());
            source(game, lp, 12, 4, "chorus_flower");
            launch(game, lp, "ender_pearl", 5, 12, 4, false);
            game.tick_projectiles(lp).unwrap();
            assert!(game.run_command(lp, "execute if block 12 200 4 chorus_flower"));
            assert!(live_items(lp).is_empty());
            source(game, lp, 4, 8, "stone");
            launch(game, lp, "arrow", 6, 4, 8, false);
            game.tick_projectiles(lp).unwrap();
            assert!(game.run_command(lp, "execute if block 4 200 8 stone"));
            assert!(live_items(lp).is_empty());
            assert!(game.run_command(lp, "gamerule block_drops false"));
            source(game, lp, 8, 8, "chorus_flower");
            launch(game, lp, "snowball", 7, 8, 8, false);
            game.tick_projectiles(lp).unwrap();
            assert!(game.run_command(lp, "execute if block 8 200 8 air"));
            assert!(live_items(lp).is_empty());
            assert!(game.run_command(lp, "gamerule block_drops true"));
            source(game, lp, 4, 12, "chorus_flower");
            assert!(game.run_command(lp, "setblock 4 200 12 air destroy"));
            assert!(live_items(lp).is_empty());
            source(game, lp, 8, 12, "dirt");
            assert!(game.run_command(lp, "setblock 8 200 12 air destroy"));
            dropped(game, lp, "minecraft:dirt");
        });
    });
}

#[test]
#[ignore = "daily"]
fn breaker_context_is_target_only_and_does_not_escape_its_level_call() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            source(game, lp, 4, 4, "chorus_flower");
            source(game, lp, 8, 4, "chorus_flower");
            source(game, lp, 12, 4, "chorus_flower");
            let target = BlockPos::new(4, 200, 4);
            let neighbor = BlockPos::new(8, 200, 4);
            let state = lp.common.lv.world.block(4, 200, 4);
            // Actual loaded states and callback/evaluator; this is an isolation
            // unit, beside the registered projectile collision regressions.
            game.with_level(lp, |_, level, _| {
                assert!(level.drop_breaker_at.is_none());
                level.drop_breaker_at = Some(target);
                level.drop_resources_now(neighbor, state);
                level.drop_resources_now(target, state);
            });
            dropped(game, lp, "minecraft:chorus_flower");
            game.with_level(lp, |_, level, _| assert!(level.drop_breaker_at.is_none()));
            for fail in [false, true] {
                let outcome: std::result::Result<(), ()> = game.with_level(lp, |_, level, _| {
                    level.drop_breaker_at = Some(target);
                    if fail {
                        return Err(());
                    }
                    Ok(())
                });
                assert_eq!(outcome.is_err(), fail);
                game.with_level(lp, |_, level, _| assert!(level.drop_breaker_at.is_none()));
            }
            // The same position on a later no-entity destruction cannot reuse
            // the former callback's presence. Nor can its neighbor.
            game.destroy_block_dropping(lp, [4, 200, 4]).unwrap();
            game.destroy_block_dropping(lp, [8, 200, 4]).unwrap();
            dropped(game, lp, "minecraft:chorus_flower");
            let kept = game.with_level(lp, |b, level, ticks| {
                assert!(level.drop_breaker_at.is_none());
                level.drop_tool = Some(((12, 200, 4), None));
                level.drop_into = Some(Vec::new());
                assert!(b.destroy_block(level, ticks, BlockPos::new(12, 200, 4), true));
                level.drop_into.take().unwrap()
            });
            assert!(kept.is_empty(), "machine's no-entity loot stays empty");
            dropped(game, lp, "minecraft:chorus_flower");
        });
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
