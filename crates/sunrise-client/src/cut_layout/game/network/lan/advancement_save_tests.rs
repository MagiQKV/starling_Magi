#[cfg(test)]
pub(in crate::game) mod connected_advancement_save_tests {

    use std::fs;

    fn progress<'a>(
        game: &'a sunrise_gameplay::game::ServerGame<'_>,
    ) -> &'a sunrise_sim::advancements::Progress {
        let host = game.server.lan.as_ref().unwrap();
        &game
            .server
            .players
            .get(host.hub.guests[0].player)
            .unwrap()
            .common
            .adv_progress
    }
    fn command(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        text: &str,
    ) -> Vec<sunrise_game_data::text::Text> {
        game.server.chat_capture = Some(Vec::new());
        let dispatcher = sunrise_command::vanilla::build_for(false, true);
        game.ui.registries.permission = 4;
        let parsed = dispatcher.parse(text, &game.ui.registries);
        let (ctx, _) = parsed
            .executable()
            .expect("actual registered dedicated command");
        let (root, ctx) = (parsed.context.clone(), ctx.clone());
        assert_eq!(
            game.run_chain(lp, &root, &ctx).unwrap(),
            if text == "reload" { 0 } else { 1 },
            "{text}"
        );
        game.server.chat_capture.take().unwrap()
    }
    #[test]
    #[ignore = "daily"]
    fn save_commands_write_the_connected_nonowners_current_advancements() {
        // Reload consults process-wide mod registration. Other fixtures may install
        // rejecting reload listeners, so run this vanilla server in its own process.
        sunrise_gameplay_common::game::in_own_process(
            "cut_layout::game::server_side::lan::connected_advancement_save_tests::save_commands_write_the_connected_nonowners_current_advancements",
            connected_advancement_save,
        );
    }

    fn connected_advancement_save() {
        use std::sync::{Arc, Mutex};
        use {
            sunrise_gameplay::game::server_side::stats,
            sunrise_gameplay_common::game::execution_role::ExecutionRole,
        };
        let mut game_resources = None;
        let mut fixture =
            sunrise_gameplay::game::game_tests::tests::server_game(&mut game_resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            game.options.execution_role = ExecutionRole::DedicatedServer;
            game.options.dedicated = Some(Vec::new());
            let dir = std::env::temp_dir().join(format!(
                "sunrise-connected-advancement-save-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            game.server.session.install_fixture_root(dir.clone());
            lp.lv.save.0 = Arc::new(sunrise_sim::save::SaveDir::new(
                dir.clone(),
                sunrise_sim::save::LevelShape::OVERWORLD,
                Some(Default::default()),
            ));
            use sunrise_server_files::user_lists::{BanList, IpBanList, OpList, WhiteList};
            game.server.server_lists.0 = Some(Arc::new(Mutex::new(
                sunrise_gameplay::game::server_side::dedicated::Lists {
                    ops: OpList::new(dir.join("ops.json")),
                    white: WhiteList::new(dir.join("whitelist.json")),
                    bans: BanList::new(dir.join("banned-players.json")),
                    ip_bans: IpBanList::new(dir.join("banned-ips.json")),
                    use_whitelist: false,
                    enforce_whitelist: false,
                    op_level: 4,
                    player_idle_timeout: 0,
                    stop: false,
                    autosave: true,
                },
            )));
            game.set_allow_commands(true);
            let _rx = sunrise_gameplay::game::server_side::lan::world_spawn_sync_tests::host_for(
                game, lp,
            );
            let host = game.server.lan.as_mut().unwrap();
            host.hub.guests.update(0, |g| g.name = "Bob".into());
            host.owner = None;
            host.hub
                .guests
                .update(0, |g| g.dimension = "minecraft:overworld".into());
            assert!(host.hub.guests[0].placed);
            assert!(!host.hub.guests[0].released);
            assert_eq!(host.hub.guests[0].uuid, 1);

            assert!(host.owner.is_none());
            assert_ne!(game.level.player_uuid, Some([0, 0, 0, 1]));
            let start_clock = game.level_data.game_time;
            let reload = command(game, lp, "reload");
            assert!(
                reload
                    .iter()
                    .any(|m| m.translation_key() == Some("commands.reload.success"))
            );
            for id in ["minecraft:story/root", "minecraft:story/mine_stone"] {
                assert!(
                    game.adv.tree.find_id(id).is_some(),
                    "actual loaded tree {id}"
                );
            }
            assert!(!progress(game).has("minecraft:story/root", "crafting_table"));
            assert!(!progress(game).has("minecraft:story/mine_stone", "get_stone"));
            command(game, lp, "advancement grant Bob only minecraft:story/root");
            let path = stats::player_json(&dir, "advancements", [0, 0, 0, 1]);
            let host = game.server.lan.as_ref().unwrap();
            assert!(progress(game).has("minecraft:story/root", "crafting_table"));
            // Seed a real prior record with the existing record writer. This is not
            // the connected save under test; its result must not substitute for it.
            game.save_guest_records(host, &host.hub.guests[0]);
            let prior: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(prior["minecraft:story/root"]["done"], true);
            assert!(prior.get("minecraft:story/mine_stone").is_none());
            command(
                game,
                lp,
                "advancement grant Bob only minecraft:story/mine_stone",
            );
            let mut failures = Vec::new();
            for (phase, save, root_expected) in [
                ("save", "save-all", true),
                ("flush", "save-all flush", false),
                ("repeat", "save-all flush", false),
            ] {
                if phase == "flush" {
                    command(game, lp, "advancement revoke Bob only minecraft:story/root");
                }
                let host = game.server.lan.as_ref().unwrap();
                assert!(host.owner.is_none());
                assert_eq!(host.hub.guests.len(), 1);
                let guest = &host.hub.guests[0];
                assert_eq!(guest.uuid, 1);
                assert!(guest.placed && !guest.released && !guest.is_fake());
                assert_eq!(
                    progress(game).has("minecraft:story/root", "crafting_table"),
                    root_expected
                );
                assert!(progress(game).has("minecraft:story/mine_stone", "get_stone"));
                let messages = command(game, lp, save);
                assert!(
                    messages
                        .iter()
                        .any(|m| m.translation_key() == Some("commands.save.success")),
                    "actual save-success receipt"
                );
                assert_eq!(game.server.lan.as_ref().unwrap().hub.guests[0].uuid, 1);
                assert_eq!(game.level_data.game_time, start_clock);
                let raw = fs::read_to_string(&path).unwrap();
                println!("phase={phase} connected_uuid=1 command={save} file={raw}");
                let saved: serde_json::Value = serde_json::from_str(&raw).unwrap();
                let root_saved = saved["minecraft:story/root"]["done"] == true;
                let stone_saved = saved["minecraft:story/mine_stone"]["done"] == true;
                if (root_saved, stone_saved) != (root_expected, true) {
                    failures.push((phase, root_saved, stone_saved, root_expected));
                }
            }
            fs::remove_dir_all(&dir).unwrap();
            assert!(
                failures.is_empty(),
                "successful connected saves kept stale advancement progress: {failures:?}"
            );
        });
    }
}

#[cfg(test)]
pub(in crate::game) mod connected_advancement_preservation_tests {

    use std::fs;

    fn record<'a>(
        game: &'a sunrise_gameplay::game::ServerGame<'_>,
    ) -> &'a sunrise_gameplay::game::server_side::PlayerRecord {
        let host = game.server.lan.as_ref().unwrap();
        game.server.players.get(host.hub.guests[0].player).unwrap()
    }
    fn command(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        text: &str,
    ) -> Vec<sunrise_game_data::text::Text> {
        game.server.chat_capture = Some(Vec::new());
        let dispatcher = sunrise_command::vanilla::build_for(false, true);
        game.ui.registries.permission = 4;
        let parsed = dispatcher.parse(text, &game.ui.registries);
        let (ctx, _) = parsed
            .executable()
            .expect("actual registered dedicated command");
        let (root, ctx) = (parsed.context.clone(), ctx.clone());
        assert_eq!(
            game.run_chain(lp, &root, &ctx).unwrap(),
            if text == "reload" { 0 } else { 1 },
            "{text}"
        );
        game.server.chat_capture.take().unwrap()
    }
    // Added after baseline: actual command/model preservation, not new Java breadth.
    #[test]
    #[ignore = "daily"]
    fn empty_progress_missing_play_and_disconnect_wrapper_stay_distinct() {
        use std::sync::{Arc, Mutex};
        use {
            sunrise_gameplay::game::server_side::stats,
            sunrise_gameplay_common::game::execution_role::ExecutionRole,
        };
        let mut game_resources = None;
        let mut fixture =
            sunrise_gameplay::game::game_tests::tests::server_game(&mut game_resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            game.options.execution_role = ExecutionRole::DedicatedServer;
            // Let a legacy launch-config gate reach the wrong-role control below.
            game.options.dedicated = Some(Vec::new());
            let dir = std::env::temp_dir().join(format!(
                "sunrise-advancement-preservation-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            game.server.session.install_fixture_root(dir.clone());
            lp.lv.save.0 = Arc::new(sunrise_sim::save::SaveDir::new(
                dir.clone(),
                sunrise_sim::save::LevelShape::OVERWORLD,
                Some(Default::default()),
            ));
            use sunrise_server_files::user_lists::{BanList, IpBanList, OpList, WhiteList};
            game.server.server_lists.0 = Some(Arc::new(Mutex::new(
                sunrise_gameplay::game::server_side::dedicated::Lists {
                    ops: OpList::new(dir.join("ops.json")),
                    white: WhiteList::new(dir.join("whitelist.json")),
                    bans: BanList::new(dir.join("banned-players.json")),
                    ip_bans: IpBanList::new(dir.join("banned-ips.json")),
                    use_whitelist: false,
                    enforce_whitelist: false,
                    op_level: 4,
                    player_idle_timeout: 0,
                    stop: false,
                    autosave: true,
                },
            )));
            game.set_allow_commands(true);
            let _rx = sunrise_gameplay::game::server_side::lan::world_spawn_sync_tests::host_for(
                game, lp,
            );
            let host = game.server.lan.as_mut().unwrap();
            host.hub.guests.update(0, |g| g.name = "Bob".into());
            host.owner = None;
            host.hub
                .guests
                .update(0, |g| g.dimension = "minecraft:overworld".into());
            assert!(host.hub.guests[0].placed);
            assert!(!host.hub.guests[0].released);
            assert_eq!(host.hub.guests[0].uuid, 1);

            assert!(host.owner.is_none());
            assert!(!record(game).server.data.disk_loaded);
            let reload = command(game, lp, "reload");
            assert!(
                reload
                    .iter()
                    .any(|m| m.translation_key() == Some("commands.reload.success"))
            );
            assert!(game.adv.tree.find_id("minecraft:story/root").is_some());
            let path = stats::player_json(&dir, "advancements", [0, 0, 0, 1]);
            let stats_path = stats::player_json(&dir, "stats", [0, 0, 0, 1]);
            let player_path = sunrise_sim::lan::playerdata::path(&dir, 1);
            assert!(!player_path.exists());
            let read = || -> serde_json::Value {
                serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap()
            };
            for (action, save, empty) in [
                (
                    "advancement grant Bob only minecraft:story/root",
                    "save-all",
                    false,
                ),
                ("advancement revoke Bob everything", "save-all flush", true),
            ] {
                command(game, lp, action);
                let held = record(game);
                assert!(
                    !held.server.data.disk_loaded,
                    "real new-player state stays unloaded"
                );
                assert_eq!(
                    held.common
                        .adv_progress
                        .criteria
                        .values()
                        .all(|m| m.is_empty()),
                    empty
                );
                let messages = command(game, lp, save);
                assert!(
                    messages
                        .iter()
                        .any(|m| m.translation_key() == Some("commands.save.success"))
                );
                assert!(player_path.is_file(), "dedicated player snapshot saved too");
                let saved = read();
                if empty {
                    assert_eq!(
                        saved.as_object().unwrap().len(),
                        1,
                        "only DataVersion, no stale progress"
                    );
                } else {
                    assert_eq!(saved["minecraft:story/root"]["done"], true);
                }
                assert!(!record(game).server.data.disk_loaded);
            }
            // A valid loaded-empty value is saved too, independently of missing play.
            let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
            game.server
                .players
                .get_mut(key)
                .unwrap()
                .server
                .data
                .disk_loaded = true;
            command(game, lp, "save-all");
            assert_eq!(read().as_object().unwrap().len(), 1);
            command(game, lp, "advancement grant Bob only minecraft:story/root");
            let before = fs::read(&path).unwrap();
            for excluded in ["unplaced", "released", "fake"] {
                let original =
                    if excluded == "fake" {
                        let guests = &mut game.server.lan.as_mut().unwrap().hub.guests;
                        let g = &guests[0];
                        let at = game
                            .server
                            .players
                            .get(g.player)
                            .unwrap()
                            .body_view()
                            .body
                            .position();
                        let fake = sunrise_sim::lan::guest::Guest::connectionless(
                            g.player,
                            g.conn,
                            g.uuid,
                            g.name.clone(),
                            g.entity_id,
                            at,
                        );
                        Some(guests.replace(0, fake, &mut game.server.players))
                    } else {
                        game.server.lan.as_mut().unwrap().hub.guests.update(
                            0,
                            |g| match excluded {
                                "unplaced" => g.placed = false,
                                _ => g.released = true,
                            },
                        );
                        None
                    };
                command(game, lp, "save-all");
                assert_eq!(
                    fs::read(&path).unwrap(),
                    before,
                    "{excluded}: connected advancement unchanged"
                );
                if let Some(original) = original {
                    game.server.lan.as_mut().unwrap().hub.guests.replace(
                        0,
                        original,
                        &mut game.server.players,
                    );
                } else {
                    game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                        g.placed = true;
                        g.released = false;
                    });
                }
            }
            let host = game.server.lan.take().unwrap();
            game.server
                .players
                .by_conn_mut(&host, 1)
                .unwrap()
                .common
                .stats
                .add("used", "minecraft:stick", 2);
            // The old disconnect wrapper still writes advancement THEN statistics.
            game.save_guest_records(&host, &host.hub.guests[0]);
            assert_eq!(read()["minecraft:story/root"]["done"], true);
            let stat: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(&stats_path).unwrap()).unwrap();
            assert_eq!(stat["stats"]["minecraft:used"]["minecraft:stick"], 2);
            assert_eq!(
                game.server
                    .players
                    .by_conn(&host, 1)
                    .unwrap()
                    .common
                    .adv_progress
                    .to_json(&game.adv.tree, sunrise_world::DATA_VERSION),
                read()
            );
            game.server.lan = Some(host);

            // Launch configuration cannot grant dedicated-only commands to another role.
            game.options.dedicated = Some(Vec::new());
            for role in [ExecutionRole::IntegratedServer, ExecutionRole::Client] {
                game.options.execution_role = role;
                let dispatcher = sunrise_command::vanilla::build_for(false, true);
                let parsed = dispatcher.parse("save-all", &game.ui.registries);
                let (ctx, _) = parsed.executable().unwrap();
                let error = game.run_chain(lp, &parsed.context, ctx).unwrap_err();
                assert_eq!(error.key, "command.unknown.command", "{role:?}");
            }
            fs::remove_dir_all(&dir).unwrap();
        });
    }
}
