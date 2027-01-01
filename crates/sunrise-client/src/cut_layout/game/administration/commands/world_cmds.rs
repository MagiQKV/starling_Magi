#![cfg(any(test, feature = "parity-fixtures"))]
#[cfg(test)]
#[path = "attribute_missing_tests.rs"]
pub(crate) mod attribute_missing_tests;

#[cfg(any(test, feature = "parity-fixtures"))]
#[path = "registered_damage_tests.rs"]
pub(crate) mod registered_damage_tests;

#[cfg(any(test, feature = "parity-fixtures"))]
pub(crate) mod datapack_damage_tests {

    use sunrise_gameplay::game::server_side::commands::world_cmds::datapack_damage_tests::with_pack;

    use sunrise_gameplay::game::server_side::commands_server::world_cmds::datapack_damage_tests::pig;

    use sunrise_gameplay::game::native_entity_refs::tests::with_game;
    use sunrise_gameplay_common::game::commands_common::Target;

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

    pub(crate) use crate::game::server_side::commands_server::world_cmds::datapack_damage_tests::run_a_datapack_explosion_type_removes_a_crystal_quietly_and_hurts_the_dragon;

    /// #2647: a damage type a world's datapack declares is in the world's frozen
    /// registry, and `/damage` with it hurts a mob, as `DamageCommand.damage`
    /// does with the `Holder` it resolved there. Every hurt path reads the
    /// world's registry, not the startup catalog, which holds no pack.
    #[test]
    #[ignore = "daily"]
    fn a_datapack_damage_type_hurts_a_mob() {
        run_a_datapack_damage_type_hurts_a_mob();
    }
    pub(crate) fn run_a_datapack_damage_type_hurts_a_mob() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                with_pack(game);
                pig(game, lp, 1, Vec3::new(0.5, 64.0, 0.5));
                assert!(game.hurt_target(lp, Target::Mob(1), 1.0, "dmgtest:zap", None, None, None));
                assert_eq!(
                    sunrise_sim::mobs::mob_synced_ref(
                        &lp.common.lv.store,
                        entity_key(lp, 1).unwrap()
                    )
                    .unwrap()
                    .health(),
                    9.0
                );
                // A type neither registry holds is still refused.
                assert!(!game.hurt_target(
                    lp,
                    Target::Mob(1),
                    1.0,
                    "dmgtest:missing",
                    None,
                    None,
                    None
                ));
                assert_eq!(
                    sunrise_sim::mobs::mob_synced_ref(
                        &lp.common.lv.store,
                        entity_key(lp, 1).unwrap()
                    )
                    .unwrap()
                    .health(),
                    9.0
                );
            });
        });
    }
    /// A datapack type's tags in the world's registry decide as vanilla's do:
    /// `#bypasses_cooldown` lets an equal repeat hit land inside the hurt
    /// cooldown, which the untagged type's is refused; `#no_anger` records no
    /// attacker on the mob.
    #[test]
    #[ignore = "daily"]
    fn a_datapack_types_tags_reach_the_mob_hurt_path() {
        run_a_datapack_types_tags_reach_the_mob_hurt_path();
    }
    pub(crate) fn run_a_datapack_types_tags_reach_the_mob_hurt_path() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                with_pack(game);
                pig(game, lp, 1, Vec3::new(0.5, 64.0, 0.5));
                pig(game, lp, 2, Vec3::new(4.5, 64.0, 0.5));
                assert!(game.hurt_target(lp, Target::Mob(1), 1.0, "dmgtest:zap", None, None, None));
                assert!(!game.hurt_target(
                    lp,
                    Target::Mob(1),
                    1.0,
                    "dmgtest:zap",
                    None,
                    None,
                    None
                ));
                assert_eq!(
                    sunrise_sim::mobs::mob_synced_ref(
                        &lp.common.lv.store,
                        entity_key(lp, 1).unwrap()
                    )
                    .unwrap()
                    .health(),
                    9.0
                );
                assert!(game.hurt_target(
                    lp,
                    Target::Mob(1),
                    1.0,
                    "dmgtest:rush",
                    None,
                    None,
                    None
                ));
                assert_eq!(
                    sunrise_sim::mobs::mob_synced_ref(
                        &lp.common.lv.store,
                        entity_key(lp, 1).unwrap()
                    )
                    .unwrap()
                    .health(),
                    8.0
                );
                // A mob's hit names its attacker, unless the type is in `#no_anger`.
                pig(game, lp, 3, Vec3::new(8.5, 64.0, 0.5));
                let attacker = Some(Target::Mob(1));
                assert!(game.hurt_target(
                    lp,
                    Target::Mob(2),
                    1.0,
                    "dmgtest:calm",
                    attacker,
                    attacker,
                    None
                ));
                assert!(game.hurt_target(
                    lp,
                    Target::Mob(3),
                    1.0,
                    "dmgtest:zap",
                    attacker,
                    attacker,
                    None
                ));
                let last_hurt_by = |_game: &sunrise_gameplay::game::ServerGame<'_>,
                                    lp: &sunrise_gameplay::game::server_side::ServerTurn,
                                    id: u32| {
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, id).unwrap())
                        .unwrap()
                        .ai
                        .last_hurt_by
                };
                assert_eq!(
                    last_hurt_by(game, lp, 2),
                    None,
                    "#no_anger records no attacker"
                );
                assert!(
                    last_hurt_by(game, lp, 3).is_some(),
                    "the untagged type does"
                );
            });
        });
    }
    /// A datapack type in `#is_explosion` takes the End crystal away without
    /// the crystal's own blast, so a pig beside it is untouched; the untagged
    /// type sets the blast off. With no player behind it, it still hurts the
    /// dragon.
    #[test]
    #[ignore = "daily"]
    fn a_datapack_explosion_type_removes_a_crystal_quietly_and_hurts_the_dragon() {
        run_a_datapack_explosion_type_removes_a_crystal_quietly_and_hurts_the_dragon();
    }
}

#[cfg(test)]
pub(crate) mod vehicle_damage_command_tests {
    use std::sync::Arc;
    use sunrise_core::position::ChunkPos;
    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1;
    use sunrise_level::chunk::Chunk;
    use {
        crate::game::load_resources, crate::settings::Settings,
        sunrise_gameplay_common::game::Options, sunrise_gameplay_common::game::Progress,
    };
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
                .join(format!("h050-{:?}", std::thread::current().id())),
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
            assert!(game.run_command(lp, "difficulty normal"));
            assert!(game.run_command(lp, "forceload add 0 0"));
        });
        test(&mut game);
    }

    #[test]
    #[ignore = "daily"]
    fn generic_commands_reach_actual_vehicle_damage_and_drop() {
        with_game(|game| {
            game.with_turn(|game, lp| {
            lp.common.pl.creative = true; // issuer creative is not an attacker
            let clock = game.level_data.game_time;
            for (kind, n) in [("oak_boat", 1), ("minecart", 2)] {
                let uuid = format!("000001f4-0000-0000-0000-{n:012x}");
                assert!(game.run_command(lp, &format!(
                    "summon {kind} 4.5 200 5.5 {{UUID:[I;500,0,0,{n}],NoGravity:1b}}"
                )));
                let key = lp
                    .common
                    .lv
                    .store
                    .by_uuid(sunrise_sim::lan::playerdata::ints_uuid([500, 0, 0, n]))
                    .and_then(|occupant| occupant.entity_key())
                    .unwrap();
                assert!(
                    game.run_command(lp, &format!("damage {uuid} 1 minecraft:generic")),
                    "accepted small hit must reach vehicle"
                );
                let damage = if kind == "oak_boat" {
                    lp.common.lv.bodies.boats.get(key).unwrap().damage
                } else {
                    lp.common.lv.bodies.carts.get(key).unwrap().damage
                };
                assert_eq!(damage, 10.0);
                assert!(game.run_command(lp, &format!("damage {uuid} 4 minecraft:generic")));
                assert!(!lp.common.lv.bodies.boats.contains(key));
                assert!(!lp.common.lv.bodies.carts.contains(key));
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .items
                        .iter()
                        .filter(|(_, d)| d.stack.item.as_ref() == format!("minecraft:{kind}")
                            && d.stack.count == 1)
                        .count(),
                    1
                );
                let n = n + 2;
                let uuid = format!("000001f4-0000-0000-0000-{n:012x}");
                assert!(game.run_command(lp, &format!(
                    "summon {kind} 8.5 200 5.5 {{UUID:[I;500,0,0,{n}],NoGravity:1b}}"
                )));
                let key = lp
                    .common
                    .lv
                    .store
                    .by_uuid(sunrise_sim::lan::playerdata::ints_uuid([500, 0, 0, n]))
                    .and_then(|occupant| occupant.entity_key())
                    .unwrap();
                assert!(game.run_command(lp, &format!("damage {uuid} 4 minecraft:generic")));
                let damage = if kind == "oak_boat" {
                    lp.common.lv.bodies.boats.get(key).unwrap().damage
                } else {
                    lp.common.lv.bodies.carts.get(key).unwrap().damage
                };
                assert_eq!(damage, 40.0, "exact threshold survives");
            }
            // Fresh rejected subjects avoid relying on vehicle data adoption.
            for (kind, n) in [("oak_boat", 5), ("minecart", 6)] {
                let uuid = format!("000001f4-0000-0000-0000-{n:012x}");
                assert!(game.run_command(lp, &format!("summon {kind} 11.5 200 5.5 {{UUID:[I;500,0,0,{n}],NoGravity:1b,Invulnerable:1b}}")));
                let key = lp
                    .common
                    .lv
                    .store
                    .by_uuid(sunrise_sim::lan::playerdata::ints_uuid([500, 0, 0, n]))
                    .and_then(|occupant| occupant.entity_key())
                    .unwrap();
                assert!(!game.run_command(lp, &format!("damage {uuid} 4 minecraft:generic")));
                let damage = if kind == "oak_boat" {
                    lp.common.lv.bodies.boats.get(key).unwrap().damage
                } else {
                    lp.common.lv.bodies.carts.get(key).unwrap().damage
                };
                assert_eq!(damage, 0.0);
            }
            assert_eq!(game.level_data.game_time, clock);
        });
        });
    }
    pub(crate) fn attribute_chat_count(
        rx: &std::sync::mpsc::Receiver<sunrise_sim::lan::Out>,
    ) -> usize {
        use sunrise_protocol::packets::play::Clientbound;
        use sunrise_sim::lan::Out;
        let mut bodies = Vec::new();
        for out in rx.try_iter() {
            match out {
                Out::Packet(body) => bodies.push(body),
                Out::Packets(more) => bodies.extend(more),
                Out::Disconnect(_) => panic!("actual registered guest disconnected"),
            }
        }
        bodies
            .iter()
            .filter(|body| {
                let mut r = sunrise_protocol::buf::Reader::new(body);
                let id = r.varint().unwrap();
                matches!(
                    Clientbound::decode(id, r.rest()).unwrap(),
                    Clientbound::SystemChat(_)
                )
            })
            .count()
    }
}

#[cfg(test)]
#[path = "particle_command_tests.rs"]
pub(crate) mod particle_command_tests;

#[cfg(test)]
#[path = "attribute_tests.rs"]
pub(crate) mod attribute_tests;

#[cfg(test)]
#[path = "effect_attribute_tests.rs"]
pub(crate) mod effect_attribute_tests;

#[cfg(test)]
pub(crate) mod attribute_modifier_command_tests {
    use std::sync::Arc;
    use sunrise_core::geometry::Vec3;
    use sunrise_core::nbt::Tag;
    use sunrise_core::position::ChunkPos;
    use sunrise_game_data::nbt_value::text;
    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1;
    use sunrise_level::chunk::Chunk;
    use sunrise_sim::motion::PlayerMotion;
    use {
        crate::game::load_resources, crate::settings::Settings,
        sunrise_gameplay_common::game::Options, sunrise_gameplay_common::game::Progress,
    };

    fn with_game(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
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
            std::path::PathBuf::from(std::env::var_os("SUNRISE_HOME").unwrap()).join(format!(
                "attribute-modifier-{:?}",
                std::thread::current().id()
            )),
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
            assert!(game.run_command(lp, "difficulty normal"));
            assert!(game.run_command(lp, "forceload add 0 0"));
        });
        test(&mut game);
    }

    /// `AttributeCommand.addModifier` uses `AttributeInstance.addPermanentModifier`;
    /// `AttributeInstance.pack` saves only permanent modifiers. A command
    /// modifier must therefore be in the player's saved list and survive a reload.
    #[test]
    #[ignore = "daily"]
    fn a_command_modifier_is_saved_with_the_player() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)));
                game.native_lifecycle
                    .begin_open(Some(mod_api::Authority::IntegratedServer));
                sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(
                    game, lp, 1, 1,
                );
                assert!(game.run_command(
                    lp,
                    "attribute @s minecraft:step_height modifier add test:a 0.4 add_value"
                ));
                assert_eq!(
                    lp.common
                        .pl
                        .player
                        .as_mut()
                        .unwrap()
                        .attribute("minecraft:step_height")
                        .unwrap(),
                    1.0
                );
                let saved = lp.common.pl.player.as_ref().unwrap().saved_attributes();
                let holds = match &saved {
                    Tag::List(instances) => instances.iter().any(|entry| {
                        text(entry.get("id")).as_deref() == Some("minecraft:step_height")
                            && matches!(
                                entry.get("modifiers"),
                                Some(Tag::List(modifiers))
                                    if modifiers
                                        .iter()
                                        .any(|m| text(m.get("id")).as_deref() == Some("test:a"))
                            )
                    }),
                    _ => false,
                };
                assert!(holds, "saved attributes: {saved:?}");
                let mut back = PlayerMotion::new(game.motion, Vec3::ZERO);
                back.apply_saved_attributes(Some(&saved));
                assert_eq!(
                    back.attribute("minecraft:step_height").unwrap(),
                    1.0,
                    "saved attributes: {saved:?}"
                );
            });
        });
    }
}
