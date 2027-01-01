use sunrise_core::geometry::Vec3;

/// `(wire id, tick count)` of each spawner in the level, in column order.
fn spawner_states(lp: &sunrise_gameplay::game::server_side::ServerTurn) -> Vec<(u32, i64)> {
    lp.common
        .lv
        .bodies
        .ominous_spawners
        .iter()
        .map(|(key, s)| (lp.common.lv.store.base(key).unwrap().id.get(), s.tick_count))
        .collect()
}

/// Ticks every spawner in the level once, in column order.
fn tick_all_spawners(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    let keys: Vec<_> = lp
        .common
        .lv
        .bodies
        .ominous_spawners
        .iter()
        .map(|(key, _)| key)
        .collect();
    for key in keys {
        game.tick_ominous_spawner_body(lp, key).unwrap();
    }
}

#[test]
#[ignore = "daily"]
fn warning_dispatch_uses_neutral_at_tick_four() {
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
        "sunrise-ominous-sound-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&scratch).unwrap();
    game.with_turn(|game, lp| {
        game.server.session.install_fixture_root(scratch.clone());
        lp.common.pl.player.set_live(PlayerMotion::new(
            game.motion,
            Vec3::new(4.5, 100.0, 4.5),
        ));

        const WARNING: &str = "minecraft:block.trial_spawner.about_to_spawn_item";
        let center = [6.5, 102.5, 4.5];
        game.start_audio_capture();
        game.server_play_sound("minecraft:block.stone.break", center, 1.0, 1.0);
        game.server_play_sound_on(6, "minecraft:block.note_block.pling", center, 1.0, 1.0);
        assert_eq!(
            game.server
                .pending_sounds
                .iter()
                .map(|s| s.source)
                .collect::<Vec<_>>(),
            [4, 6]
        );
        game.server.pending_sounds.clear();
        let (tag, _) = sunrise_core::nbt::parse_snbt(r#"{id:"minecraft:ominous_item_spawner",UUID:[I;128,0,0,1],Pos:[6.25d,102.75d,4.875d],item:{id:"minecraft:diamond",count:1},spawn_item_after_ticks:40L}"#).unwrap();
        game.load_ominous_item_spawner(lp, tag);
        assert_eq!(lp.common.lv.bodies.ominous_spawners.iter().len(), 1);
        let (key, s) = lp.common.lv.bodies.ominous_spawners.iter().next().unwrap();
        assert_eq!(s.uuid, [128, 0, 0, 1]);
        let position = lp.common.lv.store.base(key).unwrap().position();
        assert_eq!([position.x, position.y, position.z], [6.25, 102.75, 4.875]);
        assert_eq!(&*s.item.item, "minecraft:diamond");
        assert_eq!(s.item.count, 1);
        assert_eq!(s.spawn_item_after, 40);
        assert_eq!(s.tick_count, 0);
        for tick in 1..=5 {
            tick_all_spawners(game, lp);
            assert_eq!(spawner_states(lp)[0].1, tick);
            let warning: Vec<_> = game
                .server
                .pending_sounds
                .iter()
                .filter(|s| s.event == WARNING)
                .collect();
            assert_eq!(warning.len(), if tick >= 4 { 1 } else { 0 });
            if tick == 4 {
                let sound = warning[0];
                assert_eq!(sound.position, center);
                assert_eq!(sound.volume.to_bits(), 1.0f32.to_bits());
                assert_eq!(sound.pitch.to_bits(), 1.0f32.to_bits());
                assert_eq!(
                    sound.source, 6,
                    "OminousItemSpawner.tickServer explicitly selects NEUTRAL"
                );
            }
        }
        game.server_play_sound("minecraft:block.stone.break", center, 1.0, 1.0);
        assert_eq!(
            game.server.pending_sounds.last().unwrap().source,
            4,
            "the explicit warning source must not change later event-family inference"
        );
        game.stop_audio_capture();
        let _ = game;
        std::fs::remove_dir_all(scratch).unwrap();
    });
}

#[test]
#[ignore = "daily"]
fn residency_spawner_load_expiry_and_spawn_order() {
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            lp.common.lv.bodies.ominous_spawners = Default::default();
            lp.common.lv.bodies.items = Default::default();
            for (item, delay) in [("diamond", 1), ("emerald", 3), ("gold_ingot", 1)] {
                let (tag, _) = sunrise_core::nbt::parse_snbt(&format!(
                    "{{Pos:[0d,80d,0d],item:{{id:\"minecraft:{item}\",count:1}},spawn_item_after_ticks:{delay}L}}"
                )).unwrap();
                game.load_ominous_item_spawner(lp, tag);
            }
            let survivor = spawner_states(lp)[1].0;
            tick_all_spawners(game, lp);
            assert_eq!(lp.common.lv.bodies.ominous_spawners.iter().len(), 1);
            assert_eq!(spawner_states(lp)[0].0, survivor);
            assert_eq!(spawner_states(lp)[0].1, 1);
            assert_eq!(
                lp.common
                    .lv
                    .bodies
                    .items
                    .iter()
                    .map(|(_, e)| e.stack.item.as_ref())
                    .collect::<Vec<_>>(),
                ["minecraft:diamond", "minecraft:gold_ingot"]
            );
            tick_all_spawners(game, lp);
            tick_all_spawners(game, lp);
            assert_eq!(lp.common.lv.bodies.ominous_spawners.iter().len(), 0);
            assert_eq!(
                lp.common
                    .lv
                    .bodies
                    .items
                    .iter()
                    .last()
                    .unwrap()
                    .1
                    .stack
                    .item
                    .as_ref(),
                "minecraft:emerald"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn residency_command_positions_and_client_spawner_clock() {
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            game.set_allow_commands(true);
            let (tag, _) = sunrise_core::nbt::parse_snbt(
                "{Pos:[1d,80d,1d],item:{id:\"minecraft:diamond\",count:1},spawn_item_after_ticks:40L}",
            )
            .unwrap();
            game.load_ominous_item_spawner(lp, tag);
            game.spawn_creeper_cloud(lp, [2.0, 80.0, 2.0], Vec::new());
            assert!(game.run_command(
                lp,
                "tp @e[type=minecraft:ominous_item_spawner] 64.0 80.0 64.0"
            ));
            let (key, _) = lp.common.lv.bodies.ominous_spawners.iter().next().unwrap();
            let p = lp.common.lv.store.base(key).unwrap().position();
            assert_eq!([p.x, p.y, p.z], [64.0, 80.0, 64.0]);
            assert!(game.run_command(
                lp,
                "tp @e[type=minecraft:area_effect_cloud] -32.0 90.0 -48.0"
            ));
            assert_eq!(
                lp.common.lv.bodies.clouds.iter().next().unwrap().1.at,
                [-32.0, 90.0, -48.0]
            );
            #[cfg(feature = "client")]
            with_spawner_client(game, lp, |client, lp2| {
                client.tick_remote_ominous_item_spawners(lp2);
                assert_eq!(
                    lp2.common
                        .lv
                        .bodies
                        .ominous_spawners
                        .iter()
                        .next()
                        .unwrap()
                        .1
                        .tick_count,
                    1
                );
            });
        });
    });
}

#[cfg(feature = "client")]
fn with_spawner_client(
    server: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    test: impl FnOnce(
        &mut sunrise_client_gameplay::game::ClientGame<'_>,
        &mut sunrise_client_gameplay::game::ClientTurn,
    ),
) {
    use mod_api::__private::entity_types as vt;
    use sunrise_client_gameplay::game::client_side::replicas::ReplicaColumn;
    use sunrise_sim::store::family::Family;
    let spawners: Vec<_> = lp
        .common
        .lv
        .bodies
        .ominous_spawners
        .iter()
        .map(|(key, _)| {
            let base = lp.common.lv.store.base(key).unwrap();
            (base.id.get(), base.position())
        })
        .collect();
    crate::game::server_side::native_entity_refs::tests::with_client_game(|client| {
        client.with_here(|client, lp2| {
            client.level_data.game_time = server.level_data.game_time;
            for (id, at) in spawners {
                let key = client.admit_object_replica(
                    lp2,
                    id,
                    vt::OMINOUS_ITEM_SPAWNER,
                    at,
                    [0.0; 2],
                    sunrise_core::geometry::Aabb::new(at, at),
                );
                client
                    .common
                    .add_remote_ominous_item_spawner(&mut lp2.common, key);
                client
                    .client
                    .replicas
                    .finish_placement(key, ReplicaColumn::Body(Family::OminousSpawner))
                    .unwrap();
            }
            test(client, lp2);
        });
    });
}
