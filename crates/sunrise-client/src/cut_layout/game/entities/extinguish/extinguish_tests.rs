//! Powder snow and water cauldrons putting a burning player out: the hiss
//! (`Entity.playEntityOnFireExtinguishedSound`) plays either way, the block
//! change only where `mayInteract` allows it.
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::game_tests::tests::server_game;
use sunrise_sim::motion::{MotionWorld, PlayerMotion};
use sunrise_world::chunk::BlockState;
use sunrise_world::entity_move::MovementRecord;
use sunrise_world::registry::BlockStateId;

/// A server's game on the prepared resources, or None when they are absent
/// (CI has none: the tests then skip quietly).
pub(crate) fn server<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> Option<sunrise_gameplay::game::game_tests::tests::TestServerGame<'a>> {
    std::env::var_os("SUNRISE_TEST_RESOURCES")?;
    Some(server_game(resources))
}

pub(crate) fn state(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    name: &str,
    level: &str,
) -> BlockStateId {
    let mut state = BlockState {
        name: name.into(),
        properties: Default::default(),
    };
    if !level.is_empty() {
        state.properties.insert("level".into(), level.into());
    }
    game.pack.assets.registry.resolve(&state).unwrap()
}

pub(crate) fn block(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    pos: [i32; 3],
) -> String {
    let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
    game.res.facts().get(state).name.to_string()
}

/// A server's player standing in the block at `pos` (feet on its floor), on
/// fire: the tick `guest_server_tick` runs for it, its block effects and the
/// consumer of their events.
pub(crate) fn burn_in(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    pos: [i32; 3],
) {
    let at = Vec3::new(
        f64::from(pos[0]) + 0.5,
        f64::from(pos[1]),
        f64::from(pos[2]) + 0.5,
    );
    game.hold_console_body(lp, Box::new(PlayerMotion::new(game.motion, at)));
    lp.common.pl.player.as_mut().unwrap().fire_ticks = 100;
    let events = {
        let (common, state) = sunrise_gameplay_common::game::SideGame::common_and_state_mut(game);
        let level = common.native_lifecycle.epoch().and_then(|epoch| {
            let key = lp.common.lv.dim().key();
            let id = mod_api::__private::dimension_id(key)?;
            Some(mod_api::LevelRef::with_generation(
                epoch,
                key,
                sunrise_gameplay_common::game::Side::levels_generation(state, id),
            ))
        });
        let side = sunrise_gameplay_common::game_side!(lp;
                    common,
        sunrise_gameplay_common::game::native_surface::SideMeta::without_actor(
                        sunrise_gameplay_common::game::Side::actor_uuid(state),
                        level,
                        false
                    ),
                    sunrise_gameplay_common::game::side_ops::tables::SideOps::side_level_features(
                        state,
                        common.level.enabled_features.as_arc()
                    ),
                    sunrise_gameplay_common::game::side_ops::tables::SideOps::side_game_tag_items(
                        state,
                        &common.res
                    )
                );
        let player = lp.common.pl.player.as_mut().unwrap();
        // The move the client sent: standing still, inside the block.
        player.history.add(MovementRecord {
            from: at,
            to: at,
            original: None,
        });
        let damage_tags = sunrise_entity_data::damage::test_generation(&[]);
        let mut w = MotionWorld {
            side: &side,
            entities: &[],
            player,
            scene: &mut lp.common.lv.world,
            assets: &common.pack.assets,
            collision_binding: common.collision,
            resources: common.motion,
            game_time: common.level_data.game_time,
            health_rules: common.level_data.health_rules,
            health: &common.health_resources,
            tag_items: Some(common.res.items()),
            damage_tags: &damage_tags,
            loop_context: &common.loop_context,
            damage_hooks: &common.damage_hooks,
            block_registries: Some(&common.pack.block_registries),
        };
        w.server_block_damage(at).unwrap();
        std::mem::take(&mut w.player.events)
    };
    game.start_audio_capture();
    game.block_extinguish_player(lp, &events);
}

/// Outside the world border, as `/worldborder center 1000 1000` and
/// `/worldborder set 100` put the origin.
pub(crate) fn outside_the_border(
    _game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    lp.common.lv.border.set_center([1000.0, 1000.0]).unwrap();
    lp.common.lv.border.set_size(100.0).unwrap();
}

/// `PowderSnowBlock.entityInside`: the powder snow is destroyed and the
/// burning player put out, with the hiss.
#[test]
fn powder_snow_puts_a_burning_player_out_with_the_hiss() {
    let mut resources = None;
    let Some(mut fixture) = server(&mut resources) else {
        return;
    };
    let game = fixture.game_mut();
    let pos = [4, 64, 4];
    game.with_turn(|game, lp| {
        let snow = state(&*game, "minecraft:powder_snow", "");
        lp.common
            .lv
            .world
            .set(pos[0], pos[1], pos[2], snow)
            .unwrap();
        burn_in(game, lp, pos);
        assert!(
            lp.common.pl.player.as_ref().unwrap().fire_ticks <= 0,
            "fire out"
        );
        assert_eq!(
            block(&*game, lp, pos),
            "minecraft:air",
            "the snow is destroyed"
        );
        let server_hiss = game
            .server
            .pending_sounds
            .iter()
            .filter(|s| s.event == "minecraft:entity.generic.extinguish_fire")
            .count();
        assert_eq!(server_hiss, 1, "one hiss");
    });
}

/// `LayeredCauldronBlock.handleEntityOnFireInside`: the level-3 water
/// cauldron drops to level 2, and the hiss plays.
#[test]
fn a_cauldron_puts_a_burning_player_out_with_the_hiss() {
    let mut resources = None;
    let Some(mut fixture) = server(&mut resources) else {
        return;
    };
    let game = fixture.game_mut();
    let pos = [4, 64, 4];
    game.with_turn(|game, lp| {
        let water = state(&*game, "minecraft:water_cauldron", "3");
        lp.common
            .lv
            .world
            .set(pos[0], pos[1], pos[2], water)
            .unwrap();
        burn_in(game, lp, pos);
        assert!(
            lp.common.pl.player.as_ref().unwrap().fire_ticks <= 0,
            "fire out"
        );
        let level = game
            .pack
            .assets
            .registry
            .state(lp.common.lv.world.block(pos[0], pos[1], pos[2]))
            .and_then(|s| s.properties.get("level").cloned());
        assert_eq!(level.as_deref(), Some("2"), "the water drops a level");
        let server_hiss = game
            .server
            .pending_sounds
            .iter()
            .filter(|s| s.event == "minecraft:entity.generic.extinguish_fire")
            .count();
        assert_eq!(server_hiss, 1, "one hiss");
    });
}

/// `ServerPlayer.mayInteract` outside the world border: the fire still goes
/// out and the hiss still plays, but the powder snow stays.
#[test]
fn outside_the_border_powder_snow_stays_but_the_fire_goes_out() {
    let mut resources = None;
    let Some(mut fixture) = server(&mut resources) else {
        return;
    };
    let game = fixture.game_mut();
    let pos = [4, 64, 4];
    game.with_turn(|game, lp| {
        let snow = state(&*game, "minecraft:powder_snow", "");
        lp.common
            .lv
            .world
            .set(pos[0], pos[1], pos[2], snow)
            .unwrap();
        outside_the_border(game, lp);
        burn_in(game, lp, pos);
        assert!(
            lp.common.pl.player.as_ref().unwrap().fire_ticks <= 0,
            "fire out"
        );
        assert_eq!(block(&*game, lp, pos), "minecraft:powder_snow", "it stays");
        let server_hiss = game
            .server
            .pending_sounds
            .iter()
            .filter(|s| s.event == "minecraft:entity.generic.extinguish_fire")
            .count();
        assert_eq!(server_hiss, 1, "the hiss still plays");
    });
}

/// The same for a cauldron: level 3 stays level 3, the fire goes out and the
/// hiss plays.
#[test]
fn outside_the_border_a_cauldron_keeps_its_level_but_the_fire_goes_out() {
    let mut resources = None;
    let Some(mut fixture) = server(&mut resources) else {
        return;
    };
    let game = fixture.game_mut();
    let pos = [4, 64, 4];
    game.with_turn(|game, lp| {
        let water = state(&*game, "minecraft:water_cauldron", "3");
        lp.common
            .lv
            .world
            .set(pos[0], pos[1], pos[2], water)
            .unwrap();
        outside_the_border(game, lp);
        burn_in(game, lp, pos);
        assert!(
            lp.common.pl.player.as_ref().unwrap().fire_ticks <= 0,
            "fire out"
        );
        let level = game
            .pack
            .assets
            .registry
            .state(lp.common.lv.world.block(pos[0], pos[1], pos[2]))
            .and_then(|s| s.properties.get("level").cloned());
        assert_eq!(level.as_deref(), Some("3"), "it keeps its level");
        let server_hiss = game
            .server
            .pending_sounds
            .iter()
            .filter(|s| s.event == "minecraft:entity.generic.extinguish_fire")
            .count();
        assert_eq!(server_hiss, 1, "the hiss still plays");
    });
}
