//! `/damage` on an armor stand: `ArmorStand.hurtServer` returns false after
//! an explosion has broken the stand (its equipment pops, then `kill`), after
//! `in_fire` has set it on fire and after `on_fire` has burnt 4 health off a
//! burning one, so the command fails while the stand changes
//! (tools/test_stand_command_hurt_parity.py measures the same on vanilla 26.3).
use crate::game::load_resources;
use crate::settings::Settings;
use std::sync::Arc;
use sunrise_core::position::ChunkPos;
use sunrise_gameplay_common::game::Options;
use sunrise_gameplay_common::game::Progress;
use sunrise_gameplay_common::game::Resources;
use sunrise_gameplay_common::game::execution_role;
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::Who;

fn game(
    resources: &mut Option<std::sync::Arc<Resources>>,
) -> sunrise_gameplay::game::ServerGame<'_> {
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
        assert!(game.run_command(lp, "fill 0 99 0 15 99 15 stone"));
    });
    game
}

/// What a command says, and whether it succeeded.
fn say(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    command: &str,
) -> (bool, String) {
    game.server.chat_capture = Some(Vec::new());
    let ok = game.run_command(lp, command);
    let said = game.server.chat_capture.take().unwrap_or_default();
    (
        ok,
        said.iter()
            .map(sunrise_game_data::text::Text::plain)
            .collect(),
    )
}

const STAND: &str = "00000ad5-0000-0000-0000-000000000001";

fn summon(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    extra: &str,
) {
    assert!(game.run_command(
        lp,
        &format!("summon armor_stand 2.5 100 8.5 {{NoGravity:1b,UUID:[I;2773,0,0,1]{extra}}}")
    ));
    assert!(game.run_command(lp, &format!("execute if entity {STAND}")));
}

#[test]
#[ignore = "daily"]
fn a_blast_from_damage_breaks_the_stand_though_the_command_fails() {
    let _language = sunrise_game_data::lang::isolate_publication(
        sunrise_game_data::lang::Language::of("en_us", []),
    );
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    game.with_turn(|game, lp| {
        summon(
            game,
            lp,
            r#",equipment:{head:{id:"minecraft:diamond_helmet",count:1}}"#,
        );
        let (ok, said) = say(game, lp, &format!("damage {STAND} 1 minecraft:explosion"));
        assert!(!ok, "hurtServer returns false: {said}");
        assert!(said.contains("invulnerable"), "{said}");
        assert!(
            !game.run_command(lp, &format!("execute if entity {STAND}")),
            "the blast kills the stand"
        );
        assert!(
            game.run_command(
                lp,
                "execute if entity @e[type=item,nbt={Item:{id:\"minecraft:diamond_helmet\"}}]"
            ),
            "its helmet pops above its block"
        );
    });
}

#[test]
#[ignore = "daily"]
fn fire_from_damage_lights_or_burns_the_stand_though_the_command_fails() {
    let _language = sunrise_game_data::lang::isolate_publication(
        sunrise_game_data::lang::Language::of("en_us", []),
    );
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    game.with_turn(|game, lp| {
        summon(game, lp, "");
        assert!(!game.run_command(lp, &format!("damage {STAND} 1 minecraft:in_fire")));
        let (_, fire) = say(game, lp, &format!("data get entity {STAND}Fire"));
        assert!(
            fire.ends_with(": 100s"),
            "in_fire lights it for 5 s: {fire}"
        );
        // Burning, on_fire takes 4 health.
        assert!(!game.run_command(lp, &format!("damage {STAND} 1 minecraft:on_fire")));
        let (_, health) = say(game, lp, &format!("data get entity {STAND}Health"));
        assert!(health.ends_with(": 16.0f"), "{health}");
    });
}

#[test]
#[ignore = "daily"]
fn igniting_a_frozen_stand_clears_its_freeze_while_burning_keeps_it() {
    let _language = sunrise_game_data::lang::isolate_publication(
        sunrise_game_data::lang::Language::of("en_us", []),
    );
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        summon(game, lp, ",TicksFrozen:140");
        let (_, frozen) = say(game, lp, &format!("data get entity {STAND}TicksFrozen"));
        assert!(frozen.ends_with(": 140"), "{frozen}");
        assert!(!game.run_command(lp, &format!("damage {STAND} 1 minecraft:in_fire")));
        let (_, fire) = say(game, lp, &format!("data get entity {STAND}Fire"));
        assert!(fire.ends_with(": 100s"), "{fire}");
        let (ok, frozen_after) = say(game, lp, &format!("data get entity {STAND}TicksFrozen"));
        assert!(!ok, "{frozen_after}");

        // When already burning, in_fire calls causeDamage(0.15) instead of igniteForSeconds.
        assert!(game.run_command(
            lp,
            &format!("data merge entity {STAND} {{TicksFrozen:140}}")
        ));
        assert!(!game.run_command(lp, &format!("damage {STAND} 1 minecraft:in_fire")));
        let (ok, still_frozen) = say(game, lp, &format!("data get entity {STAND}TicksFrozen"));
        assert!(ok && still_frozen.ends_with(": 140"), "{still_frozen}");
    });
}

#[test]
#[ignore = "daily"]
fn damage_immunity_on_worn_boots_refuses_campfire_but_not_in_fire_or_wrong_slot() {
    let _language = sunrise_game_data::lang::isolate_publication(
        sunrise_game_data::lang::Language::of("en_us", []),
    );
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        summon(
            game,
            lp,
            r#",equipment:{feet:{id:"minecraft:diamond_boots",count:1,components:{"minecraft:enchantments":{"minecraft:frost_walker":1}}}}"#,
        );
        // campfire is in both #ignites_armor_stands and #burn_from_stepping.
        assert!(!game.run_command(lp, &format!("damage {STAND} 1 minecraft:campfire")));
        let (_, fire) = say(game, lp, &format!("data get entity {STAND} Fire"));
        assert!(fire.ends_with(": 0s"), "{fire}");
        // in_fire is not in #burn_from_stepping, so it still ignites the stand.
        assert!(!game.run_command(lp, &format!("damage {STAND} 1 minecraft:in_fire")));
        let (_, fire) = say(game, lp, &format!("data get entity {STAND} Fire"));
        assert!(fire.ends_with(": 100s"), "{fire}");
    });

    // Frost Walker on a helmet (head) is not in an active slot for the enchantment.
    let mut helmet_resources = None;
    let mut helmeted = self::game(&mut helmet_resources);
    helmeted.with_turn(|helmeted, lp| {
        summon(
            helmeted,
            lp,
            r#",equipment:{head:{id:"minecraft:diamond_helmet",count:1,components:{"minecraft:enchantments":{"minecraft:frost_walker":1}}}}"#,
        );
        assert!(!helmeted.run_command(lp, &format!("damage {STAND} 1 minecraft:campfire")));
        let (_, fire) = say(helmeted, lp, &format!("data get entity {STAND} Fire"));
        assert!(fire.ends_with(": 100s"), "{fire}");
    });
}

fn capture() {
    sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
        .with(|events| *events.borrow_mut() = Some(Vec::new()));
}

fn take_events() -> Vec<(&'static str, [f64; 3], Option<sunrise_sim::mobs::Who>)> {
    sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
        .with(|events| events.borrow_mut().take().unwrap_or_default())
}

#[test]
#[ignore = "daily"]
fn cause_damage_and_explosion_post_attributed_game_events() {
    let _language = sunrise_game_data::lang::isolate_publication(
        sunrise_game_data::lang::Language::of("en_us", []),
    );
    use sunrise_sim::mobs::Who;
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        summon(game, lp, ",Fire:200s");
        assert!(game.run_command(lp, "summon pig 14.5 100 2.5 {NoAI:1b}"));
        let pig_key = lp.common.lv.bodies.mobs.iter().next().unwrap().0;
        let pig_id = lp.common.lv.store.base(pig_key).unwrap().id.get();
        let at = [2.5, 100.0, 8.5];

        // Burning stand hurt by in_fire (0.15) posts entity_damage attributed to the pig.
        capture();
        assert!(!game.run_command(
            lp,
            &format!("damage {STAND} 1 minecraft:in_fire by @e[type=pig,limit=1]")
        ));
        assert_eq!(
            take_events(),
            vec![("minecraft:entity_damage", at, Some(Who::Mob(pig_id)))]
        );

        // Burning stand hurt by on_fire (4.0) while surviving posts entity_damage.
        capture();
        assert!(!game.run_command(
            lp,
            &format!("damage {STAND} 1 minecraft:on_fire by @e[type=pig,limit=1]")
        ));
        assert_eq!(
            take_events(),
            vec![("minecraft:entity_damage", at, Some(Who::Mob(pig_id)))]
        );

        // Burning stand broken by on_fire (health <= 0.5) posts entity_die attributed to the pig.
        assert!(game.run_command(lp, &format!("data merge entity {STAND} {{Health:4f}}")));
        capture();
        assert!(!game.run_command(
            lp,
            &format!("damage {STAND} 1 minecraft:on_fire by @e[type=pig,limit=1]")
        ));
        assert!(!game.run_command(lp, &format!("execute if entity {STAND}")));
        assert_eq!(
            take_events(),
            vec![("minecraft:entity_die", at, Some(Who::Mob(pig_id)))]
        );

        // Stand broken by explosion posts entity_die attributed to the pig.
        summon(game, lp, "");
        capture();
        assert!(!game.run_command(
            lp,
            &format!("damage {STAND} 1 minecraft:explosion by @e[type=pig,limit=1]")
        ));
        assert!(!game.run_command(lp, &format!("execute if entity {STAND}")));
        assert_eq!(
            take_events(),
            vec![("minecraft:entity_die", at, Some(Who::Mob(pig_id)))]
        );
    });
}

// Controls added after the baseline: the guards before the acting sources,
// and a stand broken once however often it is hurt.

fn items(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> String {
    say(game, lp, "execute if entity @e[type=item]").1
}

#[test]
#[ignore = "daily"]
fn control_an_absent_or_removed_stand_is_not_broken_again() {
    let _language = sunrise_game_data::lang::isolate_publication(
        sunrise_game_data::lang::Language::of("en_us", []),
    );
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    game.with_turn(|game, lp| {
        assert!(!game.run_command(lp, &format!("damage {STAND} 1 minecraft:explosion")));
        assert_eq!(items(game, lp), "Test failed");
        summon(
            game,
            lp,
            r#",equipment:{head:{id:"minecraft:diamond_helmet",count:1}}"#,
        );
        assert!(!game.run_command(lp, &format!("damage {STAND} 1 minecraft:explosion")));
        assert!(!game.run_command(lp, &format!("damage {STAND} 1 minecraft:explosion")));
        assert_eq!(items(game, lp), "Test passed. Count: 1");
    });
}

#[test]
#[ignore = "daily"]
fn control_invulnerable_and_marker_stands_refuse_the_blast() {
    let _language = sunrise_game_data::lang::isolate_publication(
        sunrise_game_data::lang::Language::of("en_us", []),
    );
    for flag in ["Invulnerable:1b", "Marker:1b"] {
        let mut game_resources = None;
        let mut game = game(&mut game_resources);
        game.with_turn(|game, lp| {
            summon(
                game,
                lp,
                &format!(r#",{flag},equipment:{{head:{{id:"minecraft:diamond_helmet",count:1}}}}"#),
            );
            assert!(!game.run_command(lp, &format!("damage {STAND} 1 minecraft:explosion")));
            assert!(
                game.run_command(lp, &format!("execute if entity {STAND}")),
                "{flag}"
            );
            assert_eq!(items(game, lp), "Test failed", "{flag}");
            assert!(!game.run_command(lp, &format!("damage {STAND} 1 minecraft:in_fire")));
            let (_, fire) = say(game, lp, &format!("data get entity {STAND}Fire"));
            assert!(fire.ends_with(": 0s"), "{flag}: {fire}");
        });
    }
}

#[test]
#[ignore = "daily"]
fn control_repeated_burning_breaks_the_stand_once() {
    let _language = sunrise_game_data::lang::isolate_publication(
        sunrise_game_data::lang::Language::of("en_us", []),
    );
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    game.with_turn(|game, lp| {
        summon(
            game,
            lp,
            r#",Fire:200s,equipment:{head:{id:"minecraft:diamond_helmet",count:1}}"#,
        );
        // Burning, in_fire takes 0.15 instead of lighting it again.
        assert!(!game.run_command(lp, &format!("damage {STAND} 1 minecraft:in_fire")));
        let (_, health) = say(game, lp, &format!("data get entity {STAND}Health"));
        assert!(
            health.ends_with(&format!(": {}f", 20.0f32 - 0.15)),
            "{health}"
        );
        assert!(game.run_command(lp, &format!("data merge entity {STAND} {{Health:20f}}")));
        // 20 -> 16 -> 12 -> 8 -> 4, then 0 breaks it.
        for _ in 0..5 {
            assert!(!game.run_command(lp, &format!("damage {STAND} 1 minecraft:on_fire")));
        }
        assert!(!game.run_command(lp, &format!("execute if entity {STAND}")));
        assert!(!game.run_command(lp, &format!("damage {STAND} 1 minecraft:on_fire")));
        assert_eq!(items(game, lp), "Test passed. Count: 1");
    });
}

// The sources that return true: `#can_break_armor_stand` and
// `#always_kills_armor_stands` hurt the stand as a hit does, and the command
// succeeds.

fn with_player(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    lp.common
        .pl
        .player
        .set_live(sunrise_sim::motion::PlayerMotion::new(
            game.motion,
            sunrise_core::geometry::Vec3::new(14.5, 100.0, 14.5),
        ));
}

#[test]
#[ignore = "daily"]
fn a_player_attack_from_damage_wobbles_then_breaks_the_stand() {
    let _language = sunrise_game_data::lang::isolate_publication(
        sunrise_game_data::lang::Language::of("en_us", []),
    );
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    game.with_turn(|game, lp| {
        summon(
            game,
            lp,
            r#",equipment:{head:{id:"minecraft:diamond_helmet",count:1}}"#,
        );
        assert!(game.run_command(lp, "summon pig 14.5 100 2.5 {NoAI:1b}"));
        // First hit: hurtServer sets lastHit and returns true; the stand stays.
        let (ok, said) = say(
            game,
            lp,
            &format!("damage {STAND} 1 minecraft:player_attack by @e[type=pig,limit=1]"),
        );
        assert!(ok, "hurtServer returns true: {said}");
        assert!(said.starts_with("Applied"), "{said}");
        assert!(game.run_command(lp, &format!("execute if entity {STAND}")));
        assert_eq!(items(game, lp), "Test failed");
        assert_eq!(
            lp.common
                .lv
                .bodies
                .armor_stands
                .iter()
                .next()
                .unwrap()
                .1
                .last_hit,
            game.level_data.game_time
        );
        // A second hit within five ticks breaks it (brokenByPlayer): the stand
        // item and its helmet drop.
        assert!(game.run_command(
            lp,
            &format!("damage {STAND} 1 minecraft:player_attack by @e[type=pig,limit=1]")
        ));
        assert!(!game.run_command(lp, &format!("execute if entity {STAND}")));
        assert_eq!(items(game, lp), "Test passed. Count: 2");
        assert!(game.run_command(
            lp,
            "execute if entity @e[type=item,nbt={Item:{id:\"minecraft:armor_stand\"}}]"
        ));
        assert!(game.run_command(
            lp,
            "execute if entity @e[type=item,nbt={Item:{id:\"minecraft:diamond_helmet\"}}]"
        ));
    });
}

#[test]
#[ignore = "daily"]
fn an_always_killing_source_breaks_the_stand_on_the_first_hit() {
    let _language = sunrise_game_data::lang::isolate_publication(
        sunrise_game_data::lang::Language::of("en_us", []),
    );
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    game.with_turn(|game, lp| {
        summon(game, lp, "");
        // minecraft:arrow is in #always_kills_armor_stands.
        assert!(game.run_command(lp, &format!("damage {STAND} 1 minecraft:arrow")));
        assert!(!game.run_command(lp, &format!("execute if entity {STAND}")));
        assert_eq!(items(game, lp), "Test passed. Count: 1");
    });
}

#[test]
#[ignore = "daily"]
fn a_creative_player_breaks_the_stand_at_once_without_drops() {
    let _language = sunrise_game_data::lang::isolate_publication(
        sunrise_game_data::lang::Language::of("en_us", []),
    );
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    game.with_turn(|game, lp| {
        with_player(game, lp);
        summon(
            game,
            lp,
            r#",equipment:{head:{id:"minecraft:diamond_helmet",count:1}}"#,
        );
        assert!(game.run_command(lp, "gamemode creative @p"));
        assert!(game.run_command(
            lp,
            &format!("damage {STAND} 1 minecraft:player_attack by @p")
        ));
        assert!(!game.run_command(lp, &format!("execute if entity {STAND}")));
        assert_eq!(items(game, lp), "Test failed");
    });
}

#[test]
#[ignore = "daily"]
fn a_player_who_may_not_build_cannot_hurt_the_stand() {
    let _language = sunrise_game_data::lang::isolate_publication(
        sunrise_game_data::lang::Language::of("en_us", []),
    );
    for mode in ["adventure", "spectator"] {
        let mut game_resources = None;
        let mut game = game(&mut game_resources);
        game.with_turn(|game, lp| {
            with_player(game, lp);
            summon(game, lp, "");
            assert!(game.run_command(lp, &format!("gamemode {mode} @p")));
            for _ in 0..2 {
                assert!(
                    !game.run_command(lp, &format!("damage {STAND} 1 minecraft:arrow by @p")),
                    "{mode}"
                );
            }
            assert!(
                game.run_command(lp, &format!("execute if entity {STAND}")),
                "{mode}"
            );
            assert_eq!(items(game, lp), "Test failed", "{mode}");
        });
    }
}

#[test]
#[ignore = "daily"]
fn control_a_source_in_neither_tag_still_fails_without_a_hurt() {
    let _language = sunrise_game_data::lang::isolate_publication(
        sunrise_game_data::lang::Language::of("en_us", []),
    );
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    game.with_turn(|game, lp| {
        summon(game, lp, "");
        assert!(!game.run_command(lp, &format!("damage {STAND} 1 minecraft:generic")));
        assert!(game.run_command(lp, &format!("execute if entity {STAND}")));
    });
}

/// The game events (name, source) posted while `f` runs.
fn events(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    f: impl FnOnce(
        &mut sunrise_gameplay::game::ServerGame<'_>,
        &mut sunrise_gameplay::game::server_side::ServerTurn,
    ),
) -> Vec<(&'static str, Option<Who>)> {
    sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
        .with(|e| *e.borrow_mut() = Some(Vec::new()));
    f(game, lp);
    sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS.with(|e| {
        e.borrow_mut()
            .take()
            .unwrap()
            .into_iter()
            .filter(|e| e.0 == "minecraft:entity_damage" || e.0 == "minecraft:entity_die")
            .map(|e| (e.0, e.2))
            .collect()
    })
}

#[test]
#[ignore = "daily"]
fn a_hit_from_damage_posts_entity_damage_then_entity_die_for_its_causing_entity() {
    let _language = sunrise_game_data::lang::isolate_publication(
        sunrise_game_data::lang::Language::of("en_us", []),
    );
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    game.with_turn(|game, lp| {
        summon(game, lp, "");
        assert!(game.run_command(lp, "summon pig 14.5 100 2.5 {NoAI:1b}"));
        let by_pig = format!("damage {STAND} 1 minecraft:player_attack by @e[type=pig,limit=1]");
        // hurtServer: the first hit gameEvent(ENTITY_DAMAGE, pig); the second,
        // within five ticks, brokenByPlayer then kill: gameEvent(ENTITY_DIE, pig).
        let first = events(game, lp, |g, lp| assert!(g.run_command(lp, &by_pig)));
        assert!(matches!(
            &first[..],
            [("minecraft:entity_damage", Some(Who::Mob(_)))]
        ));
        let second = events(game, lp, |g, lp| assert!(g.run_command(lp, &by_pig)));
        assert!(matches!(
            &second[..],
            [("minecraft:entity_die", Some(Who::Mob(_)))]
        ));
    });
}

#[test]
#[ignore = "daily"]
fn an_always_killing_source_posts_only_entity_die_for_a_stand_without_a_cause() {
    let _language = sunrise_game_data::lang::isolate_publication(
        sunrise_game_data::lang::Language::of("en_us", []),
    );
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    game.with_turn(|game, lp| {
        summon(game, lp, "");
        // No causing entity: kill attributes the event to the stand itself, which
        // the listeners see as no source. always_kills skips the wobble.
        let posted = events(game, lp, |g, lp| {
            assert!(g.run_command(lp, &format!("damage {STAND} 1 minecraft:arrow")));
        });
        assert!(matches!(&posted[..], [("minecraft:entity_die", None)]));
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
