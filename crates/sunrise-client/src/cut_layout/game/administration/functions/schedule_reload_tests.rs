//! The schedule is live state, not pack content: `TimerQueue` is an in-memory
//! `SavedData` whose firing (`TimerQueue.tick`) and `clear` (`TimerQueue.remove`)
//! drop the event from the queue, and a reload only replaces the function
//! library, so neither a fired nor a cleared event may come back. A pending
//! one is still read from the world's saved file when the world is opened.
use sunrise_gameplay::game::commands::execute::ExecState;

/// A server game whose world is a fresh folder with one pack holding
/// `hs:hello`, which counts its runs in the `hs` objective.
fn schedule_game<'a>(
    label: &str,
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> (
    sunrise_gameplay::game::game_tests::tests::TestServerGame<'a>,
    std::path::PathBuf,
) {
    let dir = std::env::temp_dir().join(format!(
        "sunrise-schedule-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    let pack = dir.join("datapacks/hs");
    let functions = pack.join("data/hs/function");
    std::fs::create_dir_all(&functions).unwrap();
    let (major, minor) = sunrise_core::version::DATA_PACK_FORMAT;
    std::fs::write(
        pack.join("pack.mcmeta"),
        serde_json::json!({"pack": {
            "description": "Scheduled events reload test", "pack_format": major,
            "min_format": [major, minor], "max_format": [major, minor],
        }})
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        functions.join("hello.mcfunction"),
        "scoreboard players add fired hs 1\n",
    )
    .unwrap();
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(resources);
    {
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            game.server.session.install_fixture_root(dir.clone());
            game.build_registries();
            game.set_allow_commands(true);
            game.reload_datapacks(lp, false, &game.level.enabled_features.clone())
                .unwrap();
            assert!(game.server.fns.0.enabled.contains(&"file/hs".to_owned()));
            assert!(
                game.server.fns.0.store.errors.is_empty(),
                "{:?}",
                game.server.fns.0.store.errors
            );
            game.run_command(lp, "scoreboard objectives add hs dummy");
        });
    }
    (fixture, dir)
}

fn run(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    line: &str,
) {
    game.server.exec.0 = ExecState::default();
    let source = game.player_source(lp);
    game.execute_line(lp, line, source).unwrap();
}

fn fired(game: &sunrise_gameplay::game::ServerGame<'_>) -> i32 {
    game.score.board.score("fired", "hs").map_or(0, |s| s.value)
}

#[test]
#[ignore = "daily"]
fn a_fired_or_cleared_event_stays_gone_across_a_reload() {
    let mut resources = None;
    let (mut fixture, dir) = schedule_game("gone", &mut resources);
    let game = fixture.game_mut();
    // A fired event: saved while pending, then run, then reloaded.
    game.with_turn(|game, lp| {
        run(game, lp, "schedule function hs:hello 5t");
        game.save_schedule();
        let due = game.level_data.game_time + 5;
        game.level_data.game_time = due;
        game.run_scheduled_functions(lp);
        assert_eq!(fired(&*game), 1);
        assert!(game.server.fns.0.schedule.is_empty());
        run(game, lp, "reload");
        game.run_scheduled_functions(lp);
        assert_eq!(fired(&*game), 1, "a fired event must not come back");
        // A cleared event: saved while pending, then `/schedule clear`-ed.
        run(game, lp, "schedule function hs:hello 100t");
        game.save_schedule();
        run(game, lp, "schedule clear hs:hello");
        assert!(game.server.fns.0.schedule.is_empty());
        run(game, lp, "reload");
        game.level_data.game_time = due + 100;
        game.run_scheduled_functions(lp);
        assert_eq!(fired(&*game), 1, "a cleared event must not come back");
        std::fs::remove_dir_all(dir).unwrap();
    });
}

#[test]
#[ignore = "daily"]
fn a_pending_event_survives_a_save_and_a_reload() {
    let mut resources = None;
    let (mut fixture, dir) = schedule_game("pending", &mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        run(game, lp, "schedule function hs:hello 40t");
        game.save_schedule();
        let due = game.level_data.game_time + 40;
        // A reload keeps the live queue: the event still fires at its time.
        run(game, lp, "reload");
        assert_eq!(game.server.fns.0.schedule.len(), 1);
        game.level_data.game_time = due;
        game.run_scheduled_functions(lp);
        assert_eq!(fired(&*game), 1);
        assert!(game.server.fns.0.schedule.is_empty());
        // A pending event of a saved world is read back when a session opens it.
        run(game, lp, "schedule function hs:hello 60t");
        game.save_schedule();
        let due = game.level_data.game_time + 60;
        game.server.fns.0 = Default::default();
        game.ensure_datapacks(lp);
        let loaded: Vec<_> = game
            .server
            .fns
            .0
            .schedule
            .iter()
            .map(|e| (e.id.clone(), e.time))
            .collect();
        assert_eq!(loaded, vec![("hs:hello".to_owned(), due)]);
        game.level_data.game_time = due;
        game.run_scheduled_functions(lp);
        assert_eq!(fired(&*game), 2);
        std::fs::remove_dir_all(dir).unwrap();
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
