use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::commands_common::Target;

#[test]
#[ignore = "daily"]
fn selectors_reject_criteria_absent_from_the_selected_definition() {
    use sunrise_sim::motion::PlayerMotion;
    use {
        crate::game::load_resources, crate::settings::Settings,
        sunrise_gameplay_common::game::Options, sunrise_gameplay_common::game::Progress,
    };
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
    let scratch = std::env::temp_dir().join(format!(
        "sunrise-criterion-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&scratch).unwrap();
    game.with_turn(|game, lp| {
        game.server.session.install_fixture_root(scratch.clone());
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(10.5, 64.0, 0.5)));

        const ROOT: &str = "minecraft:story/root";
        let tree = game.advancement_tree();
        let root = tree.get(ROOT).unwrap();
        assert_eq!(root.criteria.len(), 1);
        assert_eq!(root.criteria[0].name, "crafting_table");
        assert!(
            tree.get("minecraft:story/mine_stone")
                .unwrap()
                .criteria
                .iter()
                .any(|c| c.name == "get_stone")
        );
        let select = |g: &mut sunrise_gameplay::game::ServerGame<'_>,
                      lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                      condition: &str| {
            let text = format!("@a[advancements={{{condition}}}]");
            let selector = sunrise_command::selector::parse(
                &mut sunrise_command::Reader::new(&text),
                &sunrise_command::args::Registries::default(),
                true,
            )
            .unwrap();
            g.select(lp, &selector)
        };
        for done in [false, true, false] {
            if done {
                lp.common.pl.adv_progress.grant(
                    ROOT,
                    "crafting_table",
                    "2026-11-05 00:00:00 +0000",
                );
            } else {
                lp.common.pl.adv_progress.revoke(ROOT, "crafting_table");
            }
            let want = |yes| {
                if yes {
                    vec![Target::Player]
                } else {
                    Vec::new()
                }
            };
            assert_eq!(
                select(game, lp, &format!("{ROOT}={{crafting_table=false}}")),
                want(!done)
            );
            assert!(select(game, lp, &format!("{ROOT}={{h266_missing=false}}")).is_empty());
            assert!(select(game, lp, &format!("{ROOT}={{h266_missing=true}}")).is_empty());
            // A name defined in another advancement is still missing in this one.
            assert!(select(game, lp, &format!("{ROOT}={{get_stone=false}}")).is_empty());
            assert_eq!(
                select(game, lp, &format!("{ROOT}={{crafting_table=true}}")),
                want(done)
            );
            assert_eq!(select(game, lp, &format!("{ROOT}=true")), want(done));
            assert_eq!(select(game, lp, &format!("{ROOT}=false")), want(!done));
            assert_eq!(select(game, lp, &format!("{ROOT}={{}}")), want(true));
            assert!(select(game, lp, "h266:missing=false").is_empty());
            assert!(select(game, lp, "h266:missing={}").is_empty());
        }
        let _ = game;
        std::fs::remove_dir_all(scratch).unwrap();
    });
}
