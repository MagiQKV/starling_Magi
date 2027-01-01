//! Statistic rewrites use the same counter/dirty/criteria path as ordinary awards.
use mod_api::{Flow, Hooks, PlayerStatAwardEvent, ServerHost};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use sunrise_gameplay_common::stats::StatScoreOp;

struct Rewrite(Arc<AtomicUsize>);
#[mod_api::__subscriptions]
impl Hooks for Rewrite {
    fn register(&self, registrar: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        registrar.register_custom_stat("steps").unwrap();
    }
    fn player_stat_award(
        &self,
        _: &mut dyn ServerHost,
        event: &mut PlayerStatAwardEvent<'_>,
    ) -> Flow {
        match self.0.load(Ordering::Relaxed) {
            0 => event.value *= 2,
            1 if event.stat_type.as_str() == "minecraft:custom"
                && event.stat.as_str() == "minecraft:jump" =>
            {
                *event.stat_type = "minecraft:custom".into();
                *event.stat = "rewrite:steps".into();
                event.value = 3;
            }
            1 => return Flow::Continue,
            2 => {
                *event.stat = "test:missing".into();
                event.value = 99;
            }
            3 => {
                *event.stat_type = "test:missing".into();
                event.value = 99;
            }
            4 => {
                *event.stat = "rewrite:steps".into();
                event.value = -1;
            }
            6 | 7 => {
                *event.stat = if self.0.load(Ordering::Relaxed) == 6 {
                    "stone"
                } else {
                    ":stone"
                }
                .into();
                event.value = 99;
            }
            _ => return Flow::Cancel,
        }
        Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn rewritten_awards_update_counts_criteria_and_dirty_values_atomically() {
    let mode = Arc::new(AtomicUsize::new(0));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "rewrite",
        Box::new(Rewrite(mode.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                game.build_registries();
                assert!(
                    game.ui
                        .registries
                        .ids("minecraft:custom_stat")
                        .iter()
                        .any(|id| id == "rewrite:steps")
                );
                game.server.players.forged_actor().uuid = Some(12);
                game.server.players.forged_actor().name = Some("player".into());
                game.award_stat(lp, "mined", "minecraft:stone", 1);
                assert_eq!(lp.common.pl.stats.get("mined", "minecraft:stone"), 2);
                assert_eq!(
                    lp.common.pl.stats.events.pop(),
                    Some((
                        "minecraft:mined".into(),
                        "minecraft:stone".into(),
                        StatScoreOp::Add(2)
                    ))
                );
                assert_eq!(
                    lp.common.pl.stats.take_dirty(),
                    [("minecraft:mined".into(), "minecraft:stone".into(), 2)]
                );
                mode.store(1, Ordering::Relaxed);
                game.award_stat(lp, "custom", "minecraft:jump", 1);
                assert_eq!(lp.common.pl.stats.get("custom", "rewrite:steps"), 3);
                assert_eq!(lp.common.pl.stats.get("custom", "minecraft:jump"), 0);
                assert_eq!(
                    lp.common.pl.stats.events.pop(),
                    Some((
                        "minecraft:custom".into(),
                        "rewrite:steps".into(),
                        StatScoreOp::Add(3)
                    ))
                );
                assert_eq!(
                    lp.common.pl.stats.take_dirty(),
                    [("minecraft:custom".into(), "rewrite:steps".into(), 3)]
                );
                for invalid in 2..=4 {
                    mode.store(invalid, Ordering::Relaxed);
                    game.award_stat(lp, "custom", "minecraft:jump", 1);
                    assert_eq!(
                        lp.common.pl.stats.get("custom", "minecraft:jump"),
                        (invalid - 1) as i32
                    );
                    assert_eq!(lp.common.pl.stats.get("custom", "rewrite:steps"), 3);
                    assert_eq!(
                        lp.common.pl.stats.events.pop(),
                        Some((
                            "minecraft:custom".into(),
                            "minecraft:jump".into(),
                            StatScoreOp::Add(1)
                        ))
                    );
                }
                mode.store(5, Ordering::Relaxed);
                game.award_stat(lp, "custom", "minecraft:jump", 1);
                assert_eq!(lp.common.pl.stats.get("custom", "minecraft:jump"), 3);
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn lan_guest_awards_and_leave_game_apply_the_edited_amount() {
    let mode = Arc::new(AtomicUsize::new(0));
    let mods: mod_api::Mods =
        vec![mod_api::ModEntry::new("rewrite", Box::new(Rewrite(mode)))].into();
    mod_platform::testing::with_mods(mods, || {
        sunrise_gameplay::game::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                *game
                    .server
                    .players
                    .by_conn_mut(game.server.lan.as_ref().unwrap(), 12)
                    .unwrap() = Default::default();
                game.as_player(lp, 12, |game, lp| {
                    game.award_stat(lp, "mined", "minecraft:stone", 1);
                    assert_eq!(lp.common.pl.stats.get("mined", "minecraft:stone"), 2);
                    assert_eq!(
                        lp.common.pl.stats.take_dirty(),
                        [("minecraft:mined".into(), "minecraft:stone".into(), 2)]
                    );
                })
                .unwrap();
                game.award_leave_game(lp, 12, 12, "guest12");
                game.award_leave_game(lp, 12, 12, "guest12");
                let play = game
                    .server
                    .players
                    .by_conn_mut(game.server.lan.as_ref().unwrap(), 12)
                    .unwrap();
                assert_eq!(play.common.stats.get("custom", "minecraft:leave_game"), 2);
                assert!(play.common.stats.take_dirty().contains(&(
                    "minecraft:custom".into(),
                    "minecraft:leave_game".into(),
                    2
                )));
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn deferred_award_rewrites_only_after_outer_commit_and_abort_emits_nothing() {
    use sunrise_gameplay_common::game::transactions::DeferredEffect;
    let mode = Arc::new(AtomicUsize::new(0));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "rewrite",
        Box::new(Rewrite(mode.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        sunrise_gameplay::game::native_guest_turn_tests::with_guests(|game| {
            *game
                .server
                .players
                .by_conn_mut(game.server.lan.as_ref().unwrap(), 12)
                .unwrap() = Default::default();
            let key = sunrise_gameplay::game::server_side::players::Players::key_of(
                game.server.lan.as_ref().unwrap(),
                12,
            )
            .unwrap();
            game.with_turn(|game, lp| {
                game.storage_scope(lp, |game, lp, _| {
                    game.storage_scope(lp, |game, lp, _| {
                        game.defer_effect(
                            lp,
                            DeferredEffect::CustomStat {
                                player: key,
                                key: "jump",
                                amount: 1,
                            },
                        );
                        ((), true)
                    });
                    assert_eq!(
                        game.server
                            .players
                            .by_conn(game.server.lan.as_ref().unwrap(), 12)
                            .unwrap()
                            .common
                            .stats
                            .get("custom", "minecraft:jump"),
                        0
                    );
                    // The listener's decision is taken at root commit, not at queue time.
                    mode.store(5, Ordering::Relaxed);
                    ((), true)
                });
                assert_eq!(
                    game.server
                        .players
                        .by_conn(game.server.lan.as_ref().unwrap(), 12)
                        .unwrap()
                        .common
                        .stats
                        .get("custom", "minecraft:jump"),
                    0
                );
                mode.store(0, Ordering::Relaxed);
                game.storage_scope(lp, |game, lp, _| {
                    game.storage_scope(lp, |game, lp, _| {
                        game.defer_effect(
                            lp,
                            DeferredEffect::CustomStat {
                                player: key,
                                key: "jump",
                                amount: 1,
                            },
                        );
                        ((), true)
                    });
                    ((), false)
                });
                assert_eq!(
                    game.server
                        .players
                        .by_conn(game.server.lan.as_ref().unwrap(), 12)
                        .unwrap()
                        .common
                        .stats
                        .get("custom", "minecraft:jump"),
                    0
                );
                game.storage_scope(lp, |game, lp, _| {
                    game.defer_effect(
                        lp,
                        DeferredEffect::CustomStat {
                            player: key,
                            key: "jump",
                            amount: 1,
                        },
                    );
                    ((), true)
                });
                assert_eq!(
                    game.server
                        .players
                        .by_conn(game.server.lan.as_ref().unwrap(), 12)
                        .unwrap()
                        .common
                        .stats
                        .get("custom", "minecraft:jump"),
                    2
                );
            });
        });
    });
}

// Same survival/tool/chunk setup as native_player_destroyed_block_tests.
fn prepare_breaker(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    use sunrise_command::args::GameMode;
    use sunrise_core::{geometry::Vec3, position::ChunkPos};
    use sunrise_items::items::ItemStack;
    use sunrise_sim::motion::PlayerMotion;
    let _ = lp
        .common
        .lv
        .block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0));
    lp.common
        .lv
        .world
        .chunks
        .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
    lp.common
        .pl
        .player
        .set_live(PlayerMotion::new(game.motion, Vec3::new(4.5, 64.0, 4.5)));
    game.set_mode(lp, GameMode::Survival);
    lp.common.pl.inventory[lp.common.pl.selected] =
        Some(ItemStack::new("minecraft:diamond_pickaxe", 1));
}

fn break_stone(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    lp.common.lv.world.set(6, 64, 4, stone).unwrap();
    assert!(game.player_break_block(lp, [6, 64, 4], None).unwrap());
    assert_eq!(
        game.res
            .facts()
            .get(lp.common.lv.world.block(6, 64, 4))
            .name
            .to_string(),
        "minecraft:air"
    );
    assert_eq!(lp.common.pl.stats.get("mined", "minecraft:stone"), 2);
}

#[test]
#[ignore = "daily"]
fn real_integrated_stone_break_updates_counter_score_and_dirty_award() {
    let mode = Arc::new(AtomicUsize::new(0));
    let mods = vec![mod_api::ModEntry::new(
        "rewrite",
        Box::new(Rewrite(mode.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp2| {
                game.build_registries();
                game.set_allow_commands(true);
                prepare_breaker(game, lp2);
                game.server.players.forged_actor().uuid = Some(123);
                game.server.players.forged_actor().entity = Some(20);
                game.server.players.forged_actor().name = Some("Breaker".into());
                assert!(game.run_command(
                    lp2,
                    "scoreboard objectives add mined minecraft.mined:minecraft.stone"
                ));
                break_stone(game, lp2);
                game.tick_scoreboard(lp2);
                assert_eq!(
                    game.score
                        .board
                        .score(
                            sunrise_gameplay_common::game::chat_common::PLAYER_NAME,
                            "mined"
                        )
                        .unwrap()
                        .value,
                    2
                );
                let dirty = lp2.common.pl.stats.take_dirty();
                assert!(dirty.contains(&("minecraft:mined".into(), "minecraft:stone".into(), 2)));
                assert!(lp2.common.pl.stats.take_dirty().is_empty());
                assert!(game.run_command(
                    lp2,
                    "scoreboard objectives add steps minecraft.custom:rewrite.steps"
                ));
                mode.store(1, Ordering::Relaxed);
                {
                    use sunrise_gameplay_common::game::{
                        Side as _, SideGame as _, side_ops::tables::SideOps as _,
                    };
                    let (common, state) = game.common_and_state_mut();
                    lp2.common.pl.player.as_mut().unwrap().ground.on_ground = true;
                    let level = common.native_lifecycle.epoch().and_then(|epoch| {
                        let key = lp2.common.lv.dim().key();
                        let id = mod_api::__private::dimension_id(key)?;
                        Some(mod_api::LevelRef::with_generation(
                            epoch,
                            key,
                            state.levels_generation(id),
                        ))
                    });
                    let side = sunrise_gameplay_common::game_side!(lp2;
                        common,
                        sunrise_gameplay_common::game::native_surface::SideMeta::without_actor(state.actor_uuid(), level, state.session_lock_active()),
                        state.side_level_features(common.level.enabled_features.as_arc()),
                        state.side_game_tag_items(&common.res)
                    );
                    let damage_tags = sunrise_entity_data::damage::test_generation(&[]);
                    let mut world = sunrise_sim::motion::MotionWorld {
                        side: &side,
                        entities: &[],
                        player: lp2.common.pl.player.as_mut().unwrap(),
                        scene: &mut lp2.common.lv.world,
                        assets: &common.pack.assets,
                        collision_binding: common.collision,
                        resources: common.motion,
                        game_time: common.level_data.game_time,
                        health_rules: common.level_data.health_rules,
                        health: &common.health_resources,
                        tag_items: None,
                        damage_tags: &damage_tags,
                        loop_context: &common.loop_context,
                        damage_hooks: &common.damage_hooks,
                        block_registries: Some(&common.pack.block_registries),
                    };
                    world.jump_from_ground().unwrap();
                }
                let events = std::mem::take(&mut lp2.common.pl.player.as_mut().unwrap().events);
                game.record_combat(lp2, &events);
                game.tick_scoreboard(lp2);
                assert_eq!(lp2.common.pl.stats.get("custom", "rewrite:steps"), 3);
                assert_eq!(lp2.common.pl.stats.get("custom", "minecraft:jump"), 0);
                assert_eq!(
                    game.score
                        .board
                        .score(
                            sunrise_gameplay_common::game::chat_common::PLAYER_NAME,
                            "steps"
                        )
                        .unwrap()
                        .value,
                    3
                );
                assert!(lp2.common.pl.stats.take_dirty().contains(&(
                    "minecraft:custom".into(),
                    "rewrite:steps".into(),
                    3
                )));
            });
        });
    });
}

fn lan_real_break_and_jump(mods: mod_api::Mods, custom: &str, mode: Option<&AtomicUsize>) {
    mod_platform::testing::with_mods(mods, || {
        sunrise_gameplay::game::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                game.build_registries();
                game.set_allow_commands(true);
                *game
                    .server
                    .players
                    .by_conn_mut(game.server.lan.as_ref().unwrap(), 12)
                    .unwrap() = Default::default();
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |guest| {
                        guest.name = "stat_award_fixture".into();
                    })
                    .unwrap();
                let (tx, rx) = std::sync::mpsc::channel();
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |guest| {
                        guest.sender = sunrise_sim::lan::PlayerSender::new(tx, Arc::default());
                    })
                    .unwrap();
                assert!(game.run_command(
                    lp,
                    "scoreboard objectives add mined minecraft.mined:minecraft.stone"
                ));
                assert!(game.run_command(
                    lp,
                    &format!(
                        "scoreboard objectives add steps minecraft.custom:{}",
                        custom.replace(':', ".")
                    )
                ));
                game.as_player(lp, 12, |game, lp| {
                    prepare_breaker(game, lp);
                    break_stone(game, lp);
                })
                .unwrap();
                assert_eq!(
                    game.score
                        .board
                        .score("stat_award_fixture", "mined")
                        .unwrap()
                        .value,
                    2
                );
                let dirty = game
                    .server
                    .players
                    .by_conn_mut(game.server.lan.as_ref().unwrap(), 12)
                    .unwrap()
                    .common
                    .stats
                    .take_dirty();
                assert!(dirty.contains(&("minecraft:mined".into(), "minecraft:stone".into(), 2)));
                assert!(
                    game.server
                        .players
                        .by_conn_mut(game.server.lan.as_ref().unwrap(), 12)
                        .unwrap()
                        .common
                        .stats
                        .take_dirty()
                        .is_empty()
                );
                game.server.lan.as_ref().unwrap().hub.send_stats(12, &dirty);
                assert_dirty_packet(
                    game,
                    &rx,
                    "minecraft:mined",
                    "minecraft:block",
                    "minecraft:stone",
                    2,
                );
                if let Some(mode) = mode {
                    mode.store(1, Ordering::Relaxed);
                }
                game.guest_jump(lp, 12, [4.5, 64.0, 4.5], 0.0);
                game.tick_guests(lp);
                let play = &mut game
                    .server
                    .players
                    .by_conn_mut(game.server.lan.as_ref().unwrap(), 12)
                    .unwrap();
                assert_eq!(play.common.stats.get("custom", custom), 3);
                assert_eq!(play.common.stats.get("custom", "minecraft:jump"), 0);
                if mode.is_some() {
                    assert_eq!(play.common.stats.get("custom", "minecraft:play_time"), 1);
                    assert_eq!(
                        play.common
                            .stats
                            .get("custom", "minecraft:total_world_time"),
                        1
                    );
                    assert_eq!(
                        play.common
                            .stats
                            .get("custom", "minecraft:time_since_death"),
                        1
                    );
                    assert_eq!(
                        play.common.stats.get("custom", "minecraft:time_since_rest"),
                        1
                    );
                }
                let dirty = play.common.stats.take_dirty();
                assert!(dirty.contains(&("minecraft:custom".into(), custom.into(), 3)));
                game.server.lan.as_ref().unwrap().hub.send_stats(12, &dirty);
                assert_dirty_packet(
                    game,
                    &rx,
                    "minecraft:custom",
                    "minecraft:custom_stat",
                    custom,
                    3,
                );
                assert_eq!(
                    game.score
                        .board
                        .score("stat_award_fixture", "steps")
                        .unwrap()
                        .value,
                    3
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn real_lan_break_and_jump_use_registered_rewrite_targets() {
    let mode = Arc::new(AtomicUsize::new(0));
    let mods = vec![mod_api::ModEntry::new(
        "rewrite",
        Box::new(Rewrite(mode.clone())),
    )]
    .into();
    lan_real_break_and_jump(mods, "rewrite:steps", Some(&mode));
}

#[test]
#[ignore = "daily"]
fn lan_noncanonical_rewrite_keeps_the_entire_original_award() {
    let mode = Arc::new(AtomicUsize::new(6));
    let mods = vec![mod_api::ModEntry::new(
        "rewrite",
        Box::new(Rewrite(mode.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        sunrise_gameplay::game::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                *game
                    .server
                    .players
                    .by_conn_mut(game.server.lan.as_ref().unwrap(), 12)
                    .unwrap() = Default::default();
                for case in [6, 7] {
                    mode.store(case, Ordering::Relaxed);
                    game.as_player(lp, 12, |game, lp| {
                        game.award_stat(lp, "mined", "minecraft:dirt", 4);
                        assert_eq!(
                            lp.common.pl.stats.get("mined", "minecraft:dirt"),
                            (case - 5) as i32 * 4
                        );
                        assert_eq!(lp.common.pl.stats.get("mined", "minecraft:stone"), 0);
                        assert_eq!(
                            lp.common.pl.stats.events.pop(),
                            Some((
                                "minecraft:mined".into(),
                                "minecraft:dirt".into(),
                                StatScoreOp::Add(4)
                            ))
                        );
                        assert_eq!(
                            lp.common.pl.stats.take_dirty(),
                            [(
                                "minecraft:mined".into(),
                                "minecraft:dirt".into(),
                                (case - 5) as i32 * 4
                            )]
                        );
                    })
                    .unwrap();
                }
            })
        });
    });
}

fn assert_dirty_packet(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    rx: &std::sync::mpsc::Receiver<sunrise_sim::lan::Out>,
    ty: &str,
    registry: &str,
    key: &str,
    count: i32,
) {
    let hub = &game.server.lan.as_ref().unwrap().hub;
    let ty = hub
        .synced_id(
            &mod_api::Identifier::parse_namespaced("minecraft:stat_type").unwrap(),
            &mod_api::Identifier::parse_namespaced(ty).unwrap(),
        )
        .unwrap();
    let key = hub
        .synced_id(
            &mod_api::Identifier::parse_namespaced(registry).unwrap(),
            &mod_api::Identifier::parse_namespaced(key).unwrap(),
        )
        .unwrap();
    let mut found = Vec::new();
    for out in rx.try_iter() {
        let bodies = match out {
            sunrise_sim::lan::Out::Packet(body) => vec![body],
            sunrise_sim::lan::Out::Packets(bodies) => bodies,
            sunrise_sim::lan::Out::Disconnect(_) => panic!("unexpected disconnect"),
        };
        for body in bodies {
            let mut reader = sunrise_protocol::buf::Reader::new(&body);
            if reader.varint().unwrap() != sunrise_protocol::ids::play::clientbound::AWARD_STATS {
                continue;
            }
            for _ in 0..reader.varint().unwrap() {
                found.push((
                    reader.varint().unwrap(),
                    reader.varint().unwrap(),
                    reader.varint().unwrap(),
                ));
            }
            assert!(reader.rest().is_empty());
        }
    }
    assert_eq!(
        found
            .iter()
            .filter(|&&(t, k, _)| t == ty && k == key)
            .copied()
            .collect::<Vec<_>>(),
        [(ty, key, count)]
    );
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
