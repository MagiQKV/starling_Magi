#![cfg(any(test, feature = "parity-fixtures"))]
#[cfg(test)]
pub(crate) mod allay_owner_damage_tests {
    use mod_api::EntityId;
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::native_entity_refs::tests::with_game_at;
    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1;
    use sunrise_sim::mobs::{Damage, Mob, MobSyncedWork};
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    };

    #[test]
    #[ignore = "daily"]
    fn allay_owner_adapters_compare_the_actual_player_uuid() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/sunrise-client")
            .join(sunrise_core::VANILLA_VERSION);
        if !root.join("entity-types.json").exists() {
            eprintln!("Prepared resources unavailable; Allay Game damage coverage did not run");
            return;
        }
        with_game_at(root, |game| {
            game.with_turn(|game, lp| {
                game.build_registries();
                let actual = [101, 102, 103, 104];
                let other = [10, 20, 30, 40];
                let mut player = sunrise_sim::motion::PlayerMotion::new(game.motion, Vec3::ZERO);
                player.entity_id = 7;
                lp.common.pl.player.set_live(player);
                game.level.player_uuid = Some(actual);
                assert_eq!(game.attack_of(lp, 7).player_uuid, Some(actual));
                game.server.players.forged_actor().conn = Some(12);
                game.server.players.forged_actor().uuid =
                    Some(sunrise_sim::lan::playerdata::ints_uuid(other));
                assert_eq!(
                    game.attack_of(lp, 7).player_uuid,
                    Some(other),
                    "the acting guest is the causing player"
                );
                game.server.players.forged_actor().uuid = None;
                game.level.player_uuid = None;
                assert_eq!(
                    game.attack_of(lp, 7).player_uuid,
                    None,
                    "no invented UUID for an unknown source"
                );
                game.level.player_uuid = Some(actual);
                game.server.players.forged_actor().conn = None;
                let kind = game.res.mob_types().get("minecraft:allay").unwrap().clone();
                let before = game.level_data.game_time;
                let mut next_id = 1;
                for melee in [true, false] {
                    for liked in [Some(actual), None, Some(other)] {
                        let id = next_id;
                        next_id += 1;
                        let mut mob = Mob::new(kind.clone(), 0.0);
                        mob.extra.tame = liked.is_some();
                        mob.extra.owner = liked;
                        let mut synced = MobSyncedWork::for_mob(&mob, None);
                        synced.set_no_ai(true);
                        assert_eq!((synced.health(), mob.hurt_time), (20.0, 0));
                        let base = EntityBase::new(
                            EntityId::new(id).unwrap(),
                            mob.kind.type_key,
                            [0, 0, 0, id as i32],
                            Vec3::new(22.5, 101.0, 22.5),
                            DEFAULT_MAX_AIR,
                        );
                        let key =
                            game.admit_new_mob_with_synced(lp, base, ColdBase::new(), mob, &synced);
                        let source = Damage::player([20.5, 102.0, 20.5]);
                        let accepted = if melee {
                            game.hurt_by_player(lp, key, 2.0, source).0
                        } else {
                            // The command entry point lends its resolved attacker to the damage path.
                            let attack = game.attack_of_who(lp, source.attacker);
                            game.with_attack(lp, attack, |g, lp| {
                                g.command_damage_mob(lp, id, 2.0, source)
                            })
                        };
                        let expected = liked != Some(actual);
                        assert_eq!(accepted, expected, "melee={melee}, liked={liked:?}");
                        let landed = lp.common.lv.bodies.mobs.get(key).unwrap();
                        let landed_synced =
                            sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key).unwrap();
                        assert_eq!(landed_synced.health(), if expected { 18.0 } else { 20.0 });
                        assert_eq!(landed.extra.owner, liked);
                        assert_eq!(game.level_data.game_time, before);
                    }
                }
            })
        });
    }
}

#[cfg(any(test, feature = "parity-fixtures"))]
#[path = "registered_damage_tests_server.rs"]
pub(crate) mod registered_damage_tests;

#[cfg(any(test, feature = "parity-fixtures"))]
pub(crate) mod datapack_damage_tests {

    use sunrise_gameplay::game::server_side::commands::world_cmds::datapack_damage_tests::with_pack;

    use sunrise_gameplay::game::server_side::commands_server::world_cmds::datapack_damage_tests::pig;

    use sunrise_gameplay_common::game::commands_common::Target;

    use sunrise_gameplay::game::native_entity_refs::tests::with_game;

    use sunrise_core::geometry::Vec3;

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

    pub(crate) fn run_a_datapack_explosion_type_removes_a_crystal_quietly_and_hurts_the_dragon() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                with_pack(game);
                let crystal = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                               lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                               id: u32| {
                    game.server.next_entity = game.server.next_entity.max(id);
                    game.admit_crystal(
                        lp,
                        sunrise_gameplay_common::game::dragon_common::Crystal::new(
                            id,
                            Vec3::new(0.5, 64.0, 0.5),
                            false,
                            0,
                        ),
                        [0, 0, 0, id as i32],
                    )
                    .unwrap();
                };
                pig(game, lp, 1, Vec3::new(2.5, 64.0, 0.5));
                crystal(game, lp, 50);
                assert!(game.hurt_target(
                    lp,
                    Target::Crystal(50),
                    1.0,
                    "dmgtest:boom",
                    None,
                    None,
                    None
                ));
                assert_eq!(lp.common.lv.bodies.crystals.iter().len(), 0);
                assert_eq!(
                    sunrise_sim::mobs::mob_read(
                        &lp.common.lv.bodies.mobs,
                        &lp.common.lv.store,
                        entity_key(lp, 1).unwrap()
                    )
                    .unwrap()
                    .synced
                    .health(),
                    10.0,
                    "no blast"
                );
                crystal(game, lp, 51);
                assert!(game.hurt_target(
                    lp,
                    Target::Crystal(51),
                    1.0,
                    "dmgtest:zap",
                    None,
                    None,
                    None
                ));
                assert_eq!(lp.common.lv.bodies.crystals.iter().len(), 0);
                assert!(
                    entity_key(lp, 1)
                        .and_then(|key| sunrise_sim::mobs::mob_read(
                            &lp.common.lv.bodies.mobs,
                            &lp.common.lv.store,
                            key
                        ))
                        .is_none_or(|pig| pig.synced.health() < 10.0),
                    "the crystal's blast"
                );

                let dragon = game
                    .spawn_dragon_spawned(
                        lp,
                        [0.5, 80.0, 0.5],
                        sunrise_gameplay_common::game::creatures::SpawnSite::Plain,
                    )
                    .unwrap();
                let before = lp
                    .common
                    .lv
                    .bodies
                    .dragons
                    .get(entity_key(lp, dragon).unwrap())
                    .unwrap()
                    .health;
                assert!(game.hurt_target(
                    lp,
                    Target::Dragon(dragon),
                    4.0,
                    "dmgtest:boom",
                    None,
                    None,
                    None
                ));
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .dragons
                        .get(entity_key(lp, dragon).unwrap())
                        .unwrap()
                        .health
                        < before
                );
            });
        });
    }
}

#[cfg(test)]
pub(crate) mod vehicle_damage_command_tests {
    use crate::game::server_side::commands::world_cmds::vehicle_damage_command_tests::attribute_chat_count;
    use crate::game::server_side::commands::world_cmds::vehicle_damage_command_tests::with_game;
    use std::sync::Arc;
    use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2;

    pub(crate) fn attribute_guests(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ) -> Vec<std::sync::mpsc::Receiver<sunrise_sim::lan::Out>> {
        use std::sync::{atomic::AtomicI32, mpsc};
        use sunrise_protocol::packets::configuration::ClientInformation;
        use sunrise_sim::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
        {
            let _fixture_root = game.options.game_dir.as_ref().unwrap().join("h082-world");
            game.server.session.install_fixture_root(_fixture_root);
        }
        std::fs::create_dir_all(game.server.session.fixture_root_path()).unwrap();
        game.lan_host(
            lp,
            sunrise_gameplay::game::lan::LanSettings {
                port: 0,
                guest_commands: true,
                force_game_mode: false,
            },
            NetConfig {
                announce: false,
                ..NetConfig::loopback(0, "attribute-test".into(), 2)
            },
            HubConfig {
                default_game_mode: 1,
                guest_commands: true,
                force_game_mode: false,
                hardcore: false,
                view_distance: 2,
                simulation_distance: 2,
                allow_flight: false,
                seed: 0,
                max_players: 3,
                integrated: false,
                levels: Default::default(),
                level_seeds: Default::default(),
            },
        )
        .unwrap();
        let mut receivers = Vec::new();
        for (conn, name, position) in [
            (2, "Bob", [7.5, 100.0, 4.5]),
            (3, "Carol", [10.5, 100.0, 4.5]),
        ] {
            let (tx, rx) = mpsc::channel();
            let guest_key = sunrise_sim::lan::PlayerSlab::allocate(
                &mut game.server.players,
                sunrise_sim::lan::ActorIdentity {
                    conn,
                    uuid: sunrise_protocol::crypto::offline_uuid(name),
                    entity_id: conn as i32,
                    fake: false,
                    name: name.into(),
                },
            )
            .unwrap();
            let mut guest = Guest::new(
                guest_key,
                Joined {
                    conn,
                    uuid: sunrise_protocol::crypto::offline_uuid(name),
                    name: name.into(),
                    properties: Vec::new(),
                    info: ClientInformation::new(2),
                    brand: "test".into(),
                    sender: PlayerSender::new(tx, Arc::default()),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:25565".parse().unwrap(),
                    expected: false,
                },
                conn as i32,
                position,
                2,
            );
            guest.dimension = "minecraft:overworld".into();
            guest.placed = true;
            guest.loaded = true;
            game.server
                .players
                .get_mut(guest_key)
                .unwrap()
                .mode_parts()
                .set_mode(sunrise_core::game_mode::GameMode::Creative);
            game.server
                .players
                .get_mut(guest_key)
                .unwrap()
                .body_parts()
                .seed(position);
            game.server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .push(guest, &mut game.server.players);
            receivers.push(rx);
        }
        let host = game.server.lan.as_mut().unwrap();
        for name in ["Bob", "Carol"] {
            host.hub
                .ops
                .insert(sunrise_protocol::crypto::offline_uuid(name), 2);
        }
        host.hub.refresh_permissions(&mut game.server.players);
        assert!(host.hub.guests.iter().all(|guest| {
            game.server
                .players
                .get(guest.player)
                .unwrap()
                .server
                .permission
                == 2
        }));
        receivers
    }

    #[test]
    #[ignore = "daily"]
    fn direct_guest_attributes_adopt_the_target_and_restore_the_issuer() {
        use sunrise_core::geometry::Vec3;
        use sunrise_gameplay_common::game::commands_common::Target;
        use sunrise_sim::motion::PlayerMotion;
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::new(4.5, 100.0, 4.5)));
                sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(
                    game, lp, 1, 99,
                );
                sunrise_gameplay::game::server_side::players::turn_mode_parts(
                    &mut lp.common.pl,
                    &mut lp.pl,
                )
                .set_mode(sunrise_core::game_mode::GameMode::Creative);
                assert!(game.run_command(lp, "fill 0 99 0 15 99 15 stone"));
                assert!(game.run_command(lp, "attribute @s minecraft:armor base set 2"));
                let host_uuid = game.acting_uuid(lp);
                let clock = game.level_data.game_time;
                let dimension = lp.common.lv.dim();
                let receivers = attribute_guests(game, lp);
                for (conn, name) in [(2, "Bob"), (3, "Carol")] {
                    let g = game.command_guest_read(lp, conn).unwrap();
                    assert_eq!(g.uuid, sunrise_protocol::crypto::offline_uuid(name));
                    assert_eq!(g.body.body.health(), 20.0);
                    assert!(g.loaded && g.placed);
                    assert_eq!(g.game_mode(), 1);
                    assert_eq!(
                        game.for_player(lp, Target::Guest(conn), |_, lp| lp
                            .common
                            .pl
                            .player
                            .as_mut()
                            .unwrap()
                            .attribute("minecraft:armor")
                            .unwrap()),
                        Some(0.0)
                    );
                }
                // Existing guest-issued Player path is positive before direct Guest dispatch.
                assert_eq!(
                    game.for_player(lp, Target::Guest(2), |g, lp| g
                        .run_command(lp, "attribute @s minecraft:armor base set 3")),
                    Some(true)
                );
                assert_eq!(
                    game.for_player(lp, Target::Guest(2), |_, lp| lp
                        .common
                        .pl
                        .player
                        .as_mut()
                        .unwrap()
                        .attribute("minecraft:armor")
                        .unwrap()),
                    Some(3.0)
                );
                for rx in &receivers {
                    attribute_chat_count(rx);
                }
                game.server.chat_capture = Some(Vec::new());
                let accepted = game.run_command(lp, "attribute Bob minecraft:armor base set 4");
                let issuer = game.server.chat_capture.take().unwrap();
                // This assertion fails old on the actual guest model, not feedback alone.
                assert_eq!(
                    game.for_player(lp, Target::Guest(2), |_, lp| lp
                        .common
                        .pl
                        .player
                        .as_mut()
                        .unwrap()
                        .attribute("minecraft:armor")
                        .unwrap()),
                    Some(4.0)
                );
                assert!(accepted);
                assert_eq!(issuer.len(), 1);
                assert!(issuer[0].plain().contains("Bob"));
                assert_eq!(
                    attribute_chat_count(&receivers[0]),
                    0,
                    "success belongs to issuer, not Bob"
                );
                assert_eq!(
                    lp.common
                        .pl
                        .player
                        .as_mut()
                        .unwrap()
                        .attribute("minecraft:armor")
                        .unwrap(),
                    2.0
                );
                assert_eq!(
                    game.for_player(lp, Target::Guest(3), |_, lp| lp
                        .common
                        .pl
                        .player
                        .as_mut()
                        .unwrap()
                        .attribute("minecraft:armor")
                        .unwrap()),
                    Some(0.0)
                );
                assert_eq!(
                    game.for_player(lp, Target::Guest(2), |_, lp| lp
                        .common
                        .pl
                        .player
                        .as_mut()
                        .unwrap()
                        .attribute("minecraft:max_health")
                        .unwrap()),
                    Some(20.0)
                );
                game.server.chat_capture = Some(Vec::new());
                assert!(!game.run_command(
                    lp,
                    "attribute Bob minecraft:armor modifier remove h082:missing"
                ));
                let errors = game.server.chat_capture.take().unwrap();
                assert_eq!(errors.len(), 1);
                assert!(errors[0].plain().contains("h082:missing"));
                assert_eq!(
                    attribute_chat_count(&receivers[0]),
                    0,
                    "error returns to issuer"
                );
                game.server.chat_capture = Some(Vec::new());
                assert!(game.run_command(lp, "attribute Bob minecraft:armor base reset"));
                assert_eq!(game.server.chat_capture.take().unwrap().len(), 1);
                assert_eq!(
                    game.for_player(lp, Target::Guest(2), |_, lp| lp
                        .common
                        .pl
                        .player
                        .as_mut()
                        .unwrap()
                        .attribute("minecraft:armor")
                        .unwrap()),
                    Some(0.0)
                );
                assert_eq!(game.acting_uuid(lp), host_uuid);
                assert_eq!(game.server.players.actor_conn(), None);
                assert_eq!(lp.common.lv.dim(), dimension);
                assert_eq!(game.level_data.game_time, clock);
                assert_eq!(lp.common.pl.player.as_ref().unwrap().health.health(), 20.0);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn existing_attribute_operations_keep_their_exact_success_messages() {
        use sunrise_core::geometry::Vec3;
        use sunrise_sim::motion::PlayerMotion;
        with_game(|game| {
            game.with_turn(|game, lp| {
            lp.common.pl.player.set_live(PlayerMotion::new(
                game.motion,
                Vec3::new(4.5, 200.0, 4.5),
            ));
            sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(game, lp, 1, 99);
            assert!(
                game.run_command(lp, "summon pig 6.5 200 4.5 {UUID:[I;82,0,0,1],NoAI:1b,NoGravity:1b}")
            );
            assert!(
                game.run_command(lp, "summon armor_stand 8.5 200 4.5 {UUID:[I;82,0,0,2],NoGravity:1b}")
            );
            for target in [
                "@s",
                "00000052-0000-0000-0000-000000000001",
                "00000052-0000-0000-0000-000000000002",
            ] {
                for operation in [
                    "get",
                    "base get",
                    "base set 2",
                    "base get",
                    "base reset",
                    "modifier add h082:reply 1 add_value",
                    "modifier value get h082:reply",
                    "get",
                    "modifier remove h082:reply",
                ] {
                    let command = format!("attribute {target} minecraft:armor {operation}");
                    game.server.chat_capture = Some(Vec::new());
                    game.server.cmds.0.results = Some(Vec::new());
                    assert!(game.run_command(lp, &command), "{command}");
                    let messages = game.server.chat_capture.take().unwrap();
                    assert_eq!(messages.len(), 1, "{command}");
                    let components: Vec<_> = messages.iter().map(|m| m.component()).collect();
                    println!(
                        "H082_EXISTING {}",
                        serde_json::json!({"command":command,"messages":components,"results":game.server.cmds.0.results.take().unwrap()})
                    );
                }
            }
        })
        });
    }
}

#[cfg(test)]
#[path = "effect_attribute_tests_server.rs"]
pub(crate) mod effect_attribute_tests;
