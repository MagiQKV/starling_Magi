use crate::game::chat_common::end_clock_tests::game;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_gameplay_common::game::clocks::ClockId;
use sunrise_sim::save::Level;

/// `/time <line>`; the feedback it printed.
pub(crate) fn run(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    line: &str,
) -> String {
    game.server.chat_capture = Some(Vec::new());
    assert!(
        game.run_command(lp, &format!("time {line}")),
        "/time {line}"
    );
    let lines = game.server.chat_capture.take().unwrap();
    lines.last().expect("feedback").plain()
}

#[test]
#[ignore = "daily"]
fn time_moves_the_clock_the_end_runs_on() {
    let mut resources = None;
    let mut game = game(&mut resources);
    let world = std::env::temp_dir().join(format!("sunrise-end-clock-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&world);
    game.with_turn(|game, lp| {
        game.server.session.install_fixture_root(world.clone());
        // `DimensionTypes`: the End's dimension type's default clock.
        assert_eq!(
            game.dimension_type(lp).default_clock.as_deref(),
            Some("minecraft:the_end")
        );
        assert_eq!(
            run(game, lp, "set 5000"),
            "Set minecraft:the_end to 5000 tick(s)"
        );
        // `/time` and the End's own clock are one instance, as in vanilla.
        assert_eq!(game.ui.clocks.total(ClockId::END), 5_000);
        assert_eq!(
            run(game, lp, "query time"),
            "Clock minecraft:the_end is at 5000 tick(s)"
        );
        // It grows each tick the End's clock advances.
        game.advance_clock(lp);
        game.advance_clock(lp);
        assert_eq!(game.ui.clocks.total(ClockId::END), 5_002);
        assert_eq!(
            run(game, lp, "query time"),
            "Clock minecraft:the_end is at 5002 tick(s)"
        );
        assert_eq!(
            run(game, lp, "add 1200"),
            "Set minecraft:the_end to 6202 tick(s)"
        );
        // `/time pause` stops that same clock, and `resume` starts it again.
        assert_eq!(run(game, lp, "pause"), "Paused clock minecraft:the_end");
        for _ in 0..5 {
            game.advance_clock(lp);
        }
        assert_eq!(game.ui.clocks.total(ClockId::END), 6_202);
        assert_eq!(run(game, lp, "resume"), "Resumed clock minecraft:the_end");
        game.advance_clock(lp);
        assert_eq!(game.ui.clocks.total(ClockId::END), 6_203);
        // The clock and its pause survive a save: vanilla packs every clock into
        // world_clocks.dat, and the world opens with them.
        assert_eq!(
            run(game, lp, "set 400"),
            "Set minecraft:the_end to 400 tick(s)"
        );
        assert_eq!(run(game, lp, "pause"), "Paused clock minecraft:the_end");
        game.sync_level(lp);
        game.level.write(&world, &Default::default()).unwrap();
        game.save_world_state(lp).unwrap();
        let level = Level::read(&world).unwrap();
        assert_eq!(level.end_clock, Some(400));
        game.level = level;
        let end_total = game.level.end_clock.unwrap_or(game.level.time);
        game.ui.clocks.set_total(ClockId::END, end_total);
        game.load_world_state(lp).unwrap();
        assert_eq!(
            run(game, lp, "query time"),
            "Clock minecraft:the_end is at 400 tick(s)"
        );
        game.advance_clock(lp);
        assert_eq!(
            game.ui.clocks.total(ClockId::END),
            400,
            "the pause came back too"
        );
        assert_eq!(run(game, lp, "resume"), "Resumed clock minecraft:the_end");
        game.advance_clock(lp);
        assert_eq!(game.ui.clocks.total(ClockId::END), 401);
        let _ = std::fs::remove_dir_all(&world);
    });
}
