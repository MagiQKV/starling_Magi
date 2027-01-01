#![cfg(test)]

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::with_resident_game;

    /// A client reads its own player's damage cooldown as `LocalPlayer.hurtTo` sets it from
    /// the server's health (20 on a drop, 10 on a rise), its invulnerable time, and a tracked
    /// mob's cooldown from its damage event; an entity it doesn't keep reads None (#5694).
    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn a_client_reads_its_players_and_a_kept_mobs_damage_timers() {
        use super::super::native_entity_refs::tests::with_client_game;
        use sunrise_client_gameplay::game::client_side::native_client_session::tests::logged_client;
        use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
        use sunrise_protocol::packets::play::{self, Clientbound as C};
        use sunrise_sim::motion::PlayerMotion;
        mod_platform::testing::with_mods(Default::default(), || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let _server = logged_client(game, lp);
                    lp.common
                        .pl
                        .player
                        .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
                    let local = game
                        .local_player()
                        .unwrap()
                        .body(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: &*game,
                            lp: &*lp,
                        })
                        .unwrap()
                        .entity();
                    let health = |game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
                                  lp: &mut sunrise_client_gameplay::game::ClientTurn,
                                  health: f32| {
                        game.handle_packet(
                            lp,
                            C::SetHealth(play::SetHealth {
                                health,
                                food: 20,
                                saturation: 5.0,
                            }),
                        )
                        .unwrap();
                    };
                    // The first health after joining sets it without a flash.
                    health(game, lp, 20.0);
                    let host = &sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: &*game,
                        lp: &*lp,
                    } as &dyn mod_api::ClientHost;
                    assert_eq!(local.damage_cooldown_time(host), Some(0));
                    health(game, lp, 15.0);
                    let host = &sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: &*game,
                        lp: &*lp,
                    } as &dyn mod_api::ClientHost;
                    assert_eq!(local.damage_cooldown_time(host), Some(20));
                    health(game, lp, 18.0);
                    let host = &sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: &*game,
                        lp: &*lp,
                    } as &dyn mod_api::ClientHost;
                    assert_eq!(local.damage_cooldown_time(host), Some(10));
                    lp.common
                        .pl
                        .player
                        .as_mut()
                        .unwrap()
                        .health
                        .invulnerable_time = 6;
                    let host = &sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: &*game,
                        lp: &*lp,
                    } as &dyn mod_api::ClientHost;
                    assert_eq!(local.invulnerable_time(host), Some(6));

                    let zombie = game
                        .client
                        .remote
                        .as_ref()
                        .unwrap()
                        .builtin
                        .get("minecraft:entity_type")
                        .unwrap()
                        .id("minecraft:zombie")
                        .unwrap();
                    game.handle_packet(
                        lp,
                        C::AddEntity(play::AddEntity {
                            id: 302,
                            uuid: 0x5694_0002,
                            kind: zombie,
                            position: [2.5, 64.0, 2.5],
                            velocity: [0.0; 3],
                            pitch: 0,
                            yaw: 0,
                            head_yaw: 0,
                            data: 0,
                        }),
                    )
                    .unwrap();
                    let zombie = game.entity(lp, 302).expect("the tracked zombie");
                    let host = &sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: &*game,
                        lp: &*lp,
                    } as &dyn mod_api::ClientHost;
                    assert_eq!(zombie.damage_cooldown_time(host), Some(0));
                    assert_eq!(zombie.invulnerable_time(host), Some(0));
                    game.handle_packet(
                        lp,
                        C::DamageEvent(play::DamageEvent {
                            id: 302,
                            source_type: 0,
                            cause: None,
                            direct: None,
                            position: None,
                        }),
                    )
                    .unwrap();
                    let host = &sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: &*game,
                        lp: &*lp,
                    } as &dyn mod_api::ClientHost;
                    assert_eq!(zombie.damage_cooldown_time(host), Some(20));

                    let untracked = EntityRef::new(
                        local.epoch(),
                        EntityId::new(99).unwrap(),
                        Incarnation::ENTITY,
                    );
                    assert_eq!(untracked.damage_cooldown_time(host), None);
                    assert_eq!(untracked.invulnerable_time(host), None);
                });
            });
        });
    }

    use mod_api::{EntityId, EntityRef, Incarnation, WorldEpoch};
    use std::sync::Arc;
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::ServerGame;
    use sunrise_gameplay::game::server_side::ServerTurn;
    use sunrise_gameplay_common::game::GameGameExt1;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt6;

    use sunrise_sim::mobs::{Mob, MobType};
    use sunrise_sim::store::{
        base::{BaseFlags, DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
    };

    fn entity_key(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
        lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
    }

    fn admit_mob(
        game: &mut ServerGame<'_>,
        lp: &mut ServerTurn,
        id: u32,
        kind: Arc<MobType>,
        at: Vec3,
    ) -> EntityKey {
        let mob = Mob::new(kind, 0.0);
        let base = EntityBase::new(
            EntityId::new(id).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(lp, base, ColdBase::new(), mob)
    }

    fn admit_stand(game: &mut ServerGame<'_>, lp: &mut ServerTurn, id: u32, at: Vec3) -> EntityKey {
        let base = EntityBase::new(
            EntityId::new(id).unwrap(),
            mod_api::__private::entity_types::ARMOR_STAND,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        let stand = sunrise_sim::entities::ArmorStand::new(at, 0.0);
        game.admit_new_armor_stand(lp, base, ColdBase::new(), stand)
    }

    fn mob_of(lp: &ServerTurn, id: u32) -> &Mob {
        lp.common
            .lv
            .bodies
            .mobs
            .get(entity_key(lp, id).unwrap())
            .unwrap()
    }

    fn mob_of_mut(lp: &mut ServerTurn, id: u32) -> &mut Mob {
        let key = entity_key(lp, id).unwrap();
        lp.common.lv.bodies.mobs.get_mut(key).unwrap()
    }

    fn base_of(lp: &ServerTurn, id: u32) -> &EntityBase {
        lp.common
            .lv
            .store
            .base(entity_key(lp, id).unwrap())
            .unwrap()
    }

    fn health_of(lp: &ServerTurn, id: u32) -> f32 {
        let key = entity_key(lp, id).unwrap();
        sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
            .unwrap()
            .health()
    }

    fn lend_synced(lp: &ServerTurn, key: EntityKey) -> sunrise_sim::mobs::MobSyncedWork {
        let store = &lp.common.lv.store;
        sunrise_sim::mobs::MobSyncedWork::lend(
            store.base(key).unwrap(),
            store.cold(key).unwrap(),
            store.body(key).unwrap(),
        )
        .unwrap()
    }

    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn a_native_mods_data_damage_type_hurts_and_names_the_death() {
        use sunrise_client::mod_content_client::resolved_resources;
        use sunrise_mod_package::{Package, content::Content};
        use sunrise_sim::mod_content::ContentMod;

        let scratch = tempfile::tempdir().unwrap();
        let manifest = format!(
            "id = 'testmod'\nname = 'Damage fixture'\nversion = '1'\napi = '0.2'\n\
             side = 'both'\ncapabilities = ['registries']\n[native]\ngame = '26.3'\n\
             sunrise = '{}'\nmixins = '{}'\n",
            "a".repeat(40),
            "b".repeat(40)
        );
        let path = scratch.path().join("testmod.smod");
        let archive = Package::write_files(
            &manifest,
            &[
                (
                    "Cargo.toml",
                    b"[package]\nname='testmod'\nversion='1.0.0'\n",
                ),
                ("src/lib.rs", b""),
                (
                    "data/testmod/damage_type/matter_cannon.json",
                    br#"{"message_id":"testmod.matter_cannon","scaling":"never","exhaustion":0.0}"#,
                ),
            ],
        )
        .unwrap();
        std::fs::write(&path, archive).unwrap();
        let package = Package::read(&path).unwrap();
        let content = ContentMod {
            id: package.manifest.id.clone(),
            content: Content::read(&path, &package.manifest).unwrap(),
            jars: Vec::new(),
        };
        let _publication = sunrise_sim::datapack_net::isolate_server_publication();
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let root = game.options.resources.clone();
                // Use the package's passive-data reader and the world-open path, not
                // an entry injected into the damage catalog the hurt call reads.
                let resources = resolved_resources(
                    &root,
                    root.clone(),
                    scratch.path(),
                    &[content],
                    scratch.path().to_owned(),
                )
                .unwrap();
                let stack = sunrise_gameplay::game::functions::pack_stack(
                    scratch.path(),
                    &root,
                    resources.data(),
                    resources.data_changes(),
                    false,
                    &[],
                    &[],
                );
                let staged = game.stage_world_tables(lp, &stack, false, &root).unwrap();
                game.open_world_tables(lp, staged).unwrap();
                // Entities are found in resident columns only (`Visibility.isAccessible`).
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );

                let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                admit_mob(game, lp, 300001, pig.clone(), Vec3::ZERO);
                admit_mob(game, lp, 300002, pig, Vec3::ZERO);
                let victim = game.entity(lp, 300001).unwrap();
                let control = game.entity(lp, 300002).unwrap();
                assert_eq!(
                    victim.hurt(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        "testmod:matter_cannon",
                        2.0,
                        None,
                        None
                    ),
                    Some(true)
                );
                assert_eq!(health_of(lp, 300001), 8.0);
                assert_eq!(
                    control.hurt(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        "minecraft:player_attack",
                        2.0,
                        None,
                        None
                    ),
                    Some(true)
                );
                assert_eq!(health_of(lp, 300002), 8.0);

                // A stronger hit lands even inside the first hit's cooldown.
                assert_eq!(
                    victim.hurt(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        "testmod:matter_cannon",
                        10.0,
                        None,
                        None
                    ),
                    Some(true)
                );
                let dead_key = entity_key(lp, 300001).unwrap();
                let dead_synced = lend_synced(lp, dead_key);
                let dead_tick = lp.common.lv.store.base(dead_key).unwrap().tick_count;
                let dead = lp.common.lv.bodies.mobs.remove(dead_key).unwrap();
                assert_eq!(dead_synced.health(), 0.0);
                assert_eq!(
                    game.mob_death_message(lp, &dead, dead_synced.read(), dead_tick, None)
                        .component()["translate"],
                    "death.attack.testmod.matter_cannon"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn review_unknown_damage_type_is_refused() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                admit_mob(game, lp, 300001, pig, Vec3::ZERO);
                let victim = game.entity(lp, 300001).unwrap();
                assert_eq!(
                    victim.hurt(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        "missing:unknown",
                        5.0,
                        None,
                        None
                    ),
                    Some(false)
                );
                assert_eq!(health_of(lp, 300001), 10.0);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn review_fire_immune_query() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let blaze = game.res.mob_types().get("minecraft:blaze").unwrap().clone();
                admit_mob(game, lp, 300001, blaze, Vec3::ZERO);
                let victim = game.entity(lp, 300001).unwrap();
                assert_eq!(
                    victim.invulnerable_to_damage(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        "minecraft:in_fire"
                    ),
                    Some(true)
                );
            });
        });
    }

    struct SourceProbe(std::sync::Arc<std::sync::Mutex<Vec<(i32, i32)>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for SourceProbe {
        fn living_incoming_damage(
            &self,
            _: &mut dyn mod_api::HitHost,
            event: &mut mod_api::LivingIncomingDamageEvent<'_>,
        ) -> mod_api::Flow {
            self.0
                .lock()
                .unwrap()
                .push((event.source.direct, event.source.causing));
            mod_api::Flow::Continue
        }
    }

    #[test]
    #[ignore = "daily"]
    fn review_direct_entity_preserved() {
        let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "probe",
            Box::new(SourceProbe(heard.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_resident_game(|game| {
                game.with_turn(|game, lp| {
                    let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                    for id in 300001..=300003 {
                        admit_mob(game, lp, id, pig.clone(), Vec3::ZERO);
                    }
                    let victim = game.entity(lp, 300001).unwrap();
                    let direct = game.entity(lp, 300002).unwrap();
                    let causing = game.entity(lp, 300003).unwrap();
                    for damage_type in [
                        "minecraft:arrow",
                        "minecraft:mob_attack",
                        "minecraft:generic",
                    ] {
                        assert!(game.entity_set_damage_cooldown_time(lp, victim, 0));
                        assert_eq!(
                            victim.hurt(
                                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                                damage_type,
                                1.0,
                                Some(direct),
                                Some(causing)
                            ),
                            Some(true)
                        );
                    }
                    let mut player =
                        sunrise_sim::motion::PlayerMotion::new(game.motion, Vec3::ZERO);
                    player.entity_id = 7;
                    lp.common.pl.player.set_live(player);
                    sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(
                        game, lp, 7, 1,
                    );
                    game.set_game_mode(lp, sunrise_command::args::GameMode::Survival);
                    let victim = game.entity(lp, 7).unwrap();
                    assert_eq!(
                        victim.hurt(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            "minecraft:arrow",
                            1.0,
                            Some(direct),
                            Some(causing)
                        ),
                        Some(true)
                    );
                });
            })
        });
        assert_eq!(*heard.lock().unwrap(), vec![(300002, 300003); 4]);
    }

    /// Incoming-damage notifications, in order, with the id the hook heard.
    struct Probe(std::sync::Arc<std::sync::Mutex<Vec<(u32, String)>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Probe {
        fn living_incoming_damage(
            &self,
            _: &mut dyn mod_api::HitHost,
            event: &mut mod_api::LivingIncomingDamageEvent<'_>,
        ) -> mod_api::Flow {
            self.0
                .lock()
                .unwrap()
                .push((event.entity as u32, event.source.damage_type.to_owned()));
            mod_api::Flow::Continue
        }
    }

    #[test]
    #[ignore = "daily"]
    fn registered_vanilla_damage_keeps_its_hook_and_death_message() {
        let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "probe",
            Box::new(Probe(heard.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_resident_game(|game| {
                game.with_turn(|game, lp| {
                    let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                    admit_mob(game, lp, 300001, pig, Vec3::ZERO);
                    let victim = game.entity(lp, 300001).unwrap();
                    assert_eq!(
                        victim.hurt(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            "minecraft:dragon_breath",
                            10.0,
                            None,
                            None
                        ),
                        Some(true)
                    );
                    let dead_key = entity_key(lp, 300001).unwrap();
                    let dead_synced = lend_synced(lp, dead_key);
                    let dead_tick = lp.common.lv.store.base(dead_key).unwrap().tick_count;
                    let dead = lp.common.lv.bodies.mobs.remove(dead_key).unwrap();
                    assert_eq!(dead_synced.health(), 0.0);
                    assert_eq!(
                        game.mob_death_message(lp, &dead, dead_synced.read(), dead_tick, None)
                            .component()["translate"],
                        "death.attack.dragonBreath"
                    );
                });
            });
        });
        assert_eq!(
            *heard.lock().unwrap(),
            vec![(300001, "minecraft:dragon_breath".to_owned())]
        );
    }

    #[test]
    #[ignore = "daily"]
    fn hurt_routes_to_the_engines_damage_paths() {
        let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "probe",
            Box::new(Probe(heard.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_resident_game(|game| {
                game.with_turn(|game, lp| {
                    let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                    admit_mob(game, lp, 300001, pig, Vec3::ZERO);
                    let victim = game.entity(lp, 300001).unwrap();
                    // An accepted hit: taken, the health drops, the damage hooks
                    // the engine's own path fires are the ones that fire.
                    assert_eq!(
                        victim.hurt(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            "minecraft:generic",
                            5.0,
                            None,
                            None
                        ),
                        Some(true)
                    );
                    assert_eq!(
                        health_of(lp, 300001),
                        5.0,
                        "the pig took it (10 max health, no armor)"
                    );
                    // The cooldown: a weaker hit inside the window is refused
                    // (`LivingEntity.hurtServer`'s `damageCooldownTime` rule).
                    assert_eq!(
                        victim.hurt(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            "minecraft:generic",
                            1.0,
                            None,
                            None
                        ),
                        Some(false)
                    );
                    assert_eq!(health_of(lp, 300001), 5.0, "the window held");
                    // The flag refuses all but what bypasses it, and the query
                    // answers the same decision the hit ran.
                    assert!(game.entity_set_invulnerable(lp, victim, true));
                    assert_eq!(
                        victim.hurt(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            "minecraft:generic",
                            5.0,
                            None,
                            None
                        ),
                        Some(false)
                    );
                    assert_eq!(
                        victim.invulnerable_to_damage(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            "minecraft:generic"
                        ),
                        Some(true)
                    );
                    assert_eq!(
                        victim.invulnerable_to_damage(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            "minecraft:out_of_world"
                        ),
                        Some(false),
                        "out of world bypasses the flag"
                    );
                    assert_eq!(
                        victim.hurt(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            "minecraft:out_of_world",
                            100.0,
                            None,
                            None
                        ),
                        Some(true),
                        "and so does the hit"
                    );
                    assert!(health_of(lp, 300001) <= 0.0);
                    // The piercing query follows the flag.
                    assert_eq!(
                        victim.invulnerable_to_piercing_weapon(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                        ),
                        Some(true)
                    );
                    // A stale handle reads None and hurts nothing.
                    let stale = EntityRef::new(
                        WorldEpoch::new(victim.epoch().get() + 1),
                        EntityId::new(300001).unwrap(),
                        Incarnation::ENTITY,
                    );
                    assert_eq!(
                        stale.hurt(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            "minecraft:generic",
                            5.0,
                            None,
                            None
                        ),
                        None
                    );
                    assert_eq!(
                        stale.invulnerable_to_damage(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            "minecraft:generic"
                        ),
                        None
                    );
                    assert_eq!(
                        stale.invulnerable_to_piercing_weapon(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                        ),
                        None
                    );
                });
            });
        });
        // Every hit that entered the engine's pipeline fired its incoming
        // hook once — the accepted hit, the weaker one the cooldown window
        // refused (the window is checked inside the pipeline) and the
        // flag-bypassing kill — while the flag-refused one never entered.
        assert_eq!(
            *heard.lock().unwrap(),
            vec![
                (300001, "minecraft:generic".to_owned()),
                (300001, "minecraft:generic".to_owned()),
                (300001, "minecraft:out_of_world".to_owned()),
            ]
        );
    }

    #[test]
    #[ignore = "daily"]
    fn teams_allow_damage_without_a_team() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let zombie = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                admit_mob(game, lp, 300001, zombie.clone(), Vec3::ZERO);
                admit_mob(game, lp, 300002, zombie, Vec3::ZERO);
                let a = game.entity(lp, 300001).unwrap();
                let b = game.entity(lp, 300002).unwrap();
                // No team on either side: damage is allowed, and a mob without
                // the flag answers the piercing query false.
                assert_eq!(
                    a.entities_team_damage_allowed(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        b
                    ),
                    Some(true)
                );
                assert_eq!(
                    a.invulnerable_to_piercing_weapon(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    Some(false)
                );
                let stale = EntityRef::new(
                    WorldEpoch::new(a.epoch().get() + 1),
                    EntityId::new(300001).unwrap(),
                    Incarnation::ENTITY,
                );
                assert_eq!(
                    stale.entities_team_damage_allowed(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        b
                    ),
                    None
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_mob_keeps_its_flag_and_damage_cooldown() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let zombie = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                admit_mob(game, lp, 12, zombie, Vec3::ZERO);
                let mob = game.entity(lp, 12).unwrap();
                assert_eq!(game.entity_permanently_invulnerable(lp, mob), Some(false));
                assert!(game.entity_set_invulnerable(lp, mob, true));
                assert_eq!(game.entity_permanently_invulnerable(lp, mob), Some(true));
                assert!(base_of(lp, 12).flags.contains(BaseFlags::INVULNERABLE));
                assert_eq!(game.entity_damage_cooldown_time(lp, mob), Some(0));
                assert!(game.entity_set_damage_cooldown_time(lp, mob, 20));
                assert_eq!(mob_of(lp, 12).invulnerable, 20);
                assert_eq!(game.entity_damage_cooldown_time(lp, mob), Some(20));
                let stale = EntityRef::new(
                    WorldEpoch::new(mob.epoch().get() + 1),
                    EntityId::new(12).unwrap(),
                    Incarnation::ENTITY,
                );
                assert_eq!(game.entity_permanently_invulnerable(lp, stale), None);
                assert!(!game.entity_set_invulnerable(lp, stale, false));
                assert_eq!(game.entity_damage_cooldown_time(lp, stale), None);
                assert!(!game.entity_set_damage_cooldown_time(lp, stale, 0));
                assert!(base_of(lp, 12).flags.contains(BaseFlags::INVULNERABLE));
            });
        });
    }

    /// #916: the permanent flag reaches players and non-mob kinds, and a
    /// player's damage is really refused by it.
    #[test]
    #[ignore = "daily"]
    fn the_flag_reaches_players_and_non_mobs_and_refuses_player_damage() {
        use sunrise_sim::motion::PlayerMotion;
        super::super::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
                sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(
                    game, lp, 20, 123,
                );
                let player = game.entity(lp, 20).unwrap();
                admit_stand(game, lp, 14, Vec3::ZERO);
                let stand = game.entity(lp, 14).unwrap();

                // A player's flag, on their body, refusing their damage — and
                // `#bypasses_invulnerability` still getting past.
                assert_eq!(
                    game.entity_permanently_invulnerable(lp, player),
                    Some(false)
                );
                assert!(game.entity_set_invulnerable(lp, player, true));
                assert_eq!(game.entity_permanently_invulnerable(lp, player), Some(true));
                game.hurt_player_by(lp, "minecraft:generic", 5.0);
                assert_eq!(
                    lp.common.pl.player.as_ref().unwrap().health.health(),
                    20.0,
                    "the flag refused it"
                );
                game.hurt_player_by(lp, "minecraft:out_of_world", 100.0);
                assert!(
                    lp.common.pl.player.as_ref().unwrap().health.health() <= 0.0,
                    "out of world gets past the flag"
                );

                // A stand without saved data reads false, and the write lands in
                // the saved `Invulnerable` tag the item damage path refuses by.
                assert_eq!(game.entity_permanently_invulnerable(lp, stand), Some(false));
                assert!(game.entity_set_invulnerable(lp, stand, true));
                assert_eq!(game.entity_permanently_invulnerable(lp, stand), Some(true));
                let raw = game.entity_nbt(lp, stand).unwrap();
                assert_eq!(
                    raw.get_str("Invulnerable"),
                    Some(&sunrise_core::nbt::Tag::Byte(1))
                );
                // The timer tag rides along the same compound.
                assert!(game.entity_set_invulnerable_time(lp, stand, 12));
                assert_eq!(game.entity_invulnerable_time(lp, stand), Some(12));
                let raw = game.entity_nbt(lp, stand).unwrap();
                assert_eq!(
                    raw.get_str("invulnerable_time"),
                    Some(&sunrise_core::nbt::Tag::Int(12))
                );
            });
        });
    }

    /// A lit stone floor under the origin, so a mob's tick survives it.
    fn floor(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ) {
        for (x, z) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
            let mut chunk = sunrise_level::chunk::Chunk::empty(x, z);
            chunk.lit = true;
            lp.common
                .lv
                .world
                .chunks
                .insert((x, z), std::sync::Arc::new(chunk));
        }
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in -8..8 {
            for z in -8..8 {
                lp.common.lv.world.set(x, 63, z, stone).unwrap();
            }
        }
    }

    /// #916: `Entity.invulnerableTime` is its own field — never the living
    /// damage cooldown — on a mob and a player alike, and both survive a
    /// save and load.
    #[test]
    #[ignore = "daily"]
    fn the_entity_timer_never_shares_the_living_cooldown() {
        use sunrise_sim::motion::PlayerMotion;
        super::super::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| {
                // The #170 recipe: two zombies on a lit stone floor, kept from
                // despawning while their tick runs.
                let zombie = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                admit_mob(game, lp, 12, zombie.clone(), Vec3::new(0.5, 64.0, 0.5));
                admit_mob(game, lp, 13, zombie, Vec3::new(5.5, 64.0, 0.5));
                floor(game, lp);
                let mob = game.entity(lp, 12).unwrap();
                let mob_ref = game.mob(lp, game.entity(lp, 12).unwrap()).unwrap();
                assert!(mob_ref.set_persistence_required(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                ));
                assert!(mob_ref.set_no_action_time(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    650
                ));

                // Different fields, counted down side by side by the base tick.
                assert!(game.entity_set_damage_cooldown_time(lp, mob, 15));
                assert!(game.entity_set_invulnerable_time(lp, mob, 5));
                game.tick_mobs(lp).unwrap();
                assert_eq!(game.entity_damage_cooldown_time(lp, mob), Some(14));
                assert_eq!(game.entity_invulnerable_time(lp, mob), Some(4));
                sunrise_gameplay::game::server_side::creatures_server::projectile_targets_tests::clear_entities(
                    game, lp,
                );

                // The player's two, on the same clock.
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
                sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(
                    game, lp, 20, 123,
                );
                let player = game.entity(lp, 20).unwrap();
                assert!(game.entity_set_damage_cooldown_time(lp, player, 7));
                assert!(game.entity_set_invulnerable_time(lp, player, 3));
                lp.common.pl.player.as_mut().unwrap().health.advance_clock();
                assert_eq!(game.entity_damage_cooldown_time(lp, player), Some(6));
                assert_eq!(game.entity_invulnerable_time(lp, player), Some(2));

                // A mob's flag and timer survive a save and a load, as vanilla
                // writes them (`Invulnerable`, `invulnerable_time`).
                let zombie = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                admit_mob(game, lp, 30, zombie, Vec3::new(0.5, 64.0, 0.5));
                let zombie30 = game.entity(lp, 30).unwrap();
                assert!(game.entity_set_invulnerable(lp, zombie30, true));
                mob_of_mut(lp, 30).invulnerable_time = 9;
                let zombie_key = entity_key(lp, 30).unwrap();
                let tag = sunrise_sim::entity_nbt::mob_to_nbt(
                    mob_of(lp, 30),
                    lp.common.lv.store.base(zombie_key).unwrap(),
                    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, zombie_key).unwrap(),
                    None,
                    None,
                    |_| None,
                    &Default::default(),
                );
                let (back_base, back, _) =
                    sunrise_sim::entity_nbt::mob_from_nbt(&tag, game.res.mob_types(), 30, None)
                        .unwrap();
                assert!(back_base.flags.contains(BaseFlags::INVULNERABLE));
                assert_eq!(back.invulnerable_time, 9);
            });
        });
    }

    /// #916, review: the window really refuses. A mod sets the timer and the
    /// entity no longer takes damage — nothing but what bypasses
    /// invulnerability — and enemies no longer see it as a target, until the
    /// window closes.
    #[test]
    #[ignore = "daily"]
    #[cfg(any())]
    fn the_window_refuses_damage_and_hides_the_mob_from_enemies() {
        use sunrise_core::geometry::Vec3;
        use sunrise_sim::mobs::{Damage, DamageKind, Mob};
        super::super::native_entity_refs::tests::with_resident_game(|game| {
            // The #170 recipe: two zombies on a lit stone floor, kept from
            // despawning while their tick runs.
            let zombie = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.entities
                .mobs
                .push(Mob::new(12, zombie.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0));
            game.entities
                .mobs
                .push(Mob::new(13, zombie, Vec3::new(5.5, 64.0, 0.5), 0.0));
            floor(game);
            let victim = game.entity(12).unwrap();
            let enemy = game.entity(13).unwrap();
            let keep = |game: &mut sunrise_gameplay::game::ServerGame<'_>| {
                let m = game.mob(game.entity(12).unwrap()).unwrap();
                m.set_persistence_required(game);
                m.set_no_action_time(game, 650);
            };
            keep(game);

            // The window refuses a hit nothing-bypassing; the void goes
            // through (`Entity.isInvulnerableToBase`).
            assert!(game.entity_set_invulnerable_time(victim, 60));
            let before = game.entities.mobs[0].health;
            assert!(!game.entities.mobs[0].damage(
                sunrise_gameplay::game::server_side::entity_server::damage_level_of!(
                    game,
                    &sunrise_sim::health::NO_ATTACK,
                    no_push,
                    None
                ),
                5.0,
                Damage::of(DamageKind::Generic),
            ));
            assert_eq!(
                game.entities.mobs[0].health, before,
                "the window refused it"
            );
            assert!(game.entities.mobs[0].damage(
                sunrise_gameplay::game::server_side::entity_server::damage_level_of!(
                    game,
                    &sunrise_sim::health::NO_ATTACK,
                    no_push,
                    None
                ),
                100.0,
                Damage::of(DamageKind::OutOfWorld),
            ));
            assert!(game.entities.mobs[0].health <= 0.0, "the void gets past");

            // `canBeSeenAsEnemy`: the facts enemies ask about carry the window
            // too (`Mob::seen`, `isInvulnerable`).
            game.entities.mobs[0].health = 20.0;
            assert!(game.entities.mobs[0].invulnerable_time > 0);
            assert!(game.entities.mobs[0].is_invulnerable());
            assert!(game.entities.mobs[0].seen(None, game.items()).invulnerable);
            // ...and once the window has run out, the enemy sees it again.
            game.entities.mobs[0].invulnerable_time = 1;
            game.tick_mobs().unwrap();
            assert_eq!(game.entities.mobs[0].invulnerable_time, 0);
            assert!(!game.entities.mobs[0].seen(None, game.items()).invulnerable);
            let _ = enemy;
            keep(game);
        });
    }

    /// #916, review round 2: `Entity.setInvulnerable` on a player is the
    /// permanent flag, apart from `Abilities.invulnerable` — the abilities
    /// stay untouched, a survival hit is refused and a creative player's
    /// passes the flag (`isInvulnerableToBase`'s one exception), while the
    /// ability gate (a creative player's own mode) holds even a creative
    /// hit back, as vanilla `Player.hurtServer` does.
    #[test]
    #[ignore = "daily"]
    fn the_players_permanent_flag_is_apart_from_their_abilities() {
        use sunrise_sim::motion::PlayerMotion;
        super::super::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
                sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(
                    game, lp, 20, 123,
                );
                let player = game.entity(lp, 20).unwrap();

                // The window refuses an ordinary hit; a creative player's
                // `player_attack` passes it (`DamageSource.isCreativePlayer`).
                assert!(game.entity_set_invulnerable_time(lp, player, 60));
                game.mob_hits_player(lp, 5.0, [0.0; 3], "minecraft:player_attack");
                assert_eq!(
                    lp.common.pl.player.as_ref().unwrap().health.health(),
                    20.0,
                    "the window refused it"
                );
                game.mob_hits_player_from(lp, 5.0, [0.0; 3], "minecraft:player_attack", true);
                assert_eq!(
                    lp.common.pl.player.as_ref().unwrap().health.health(),
                    15.0,
                    "a creative player's hit passes the window"
                );
                lp.common
                    .pl
                    .player
                    .as_mut()
                    .unwrap()
                    .health
                    .invulnerable_time = 0;
                // The landed hit started the hurt cooldown: a later hit must
                // out-damage it to land at all (`LivingEntity.hurtServer`).
                lp.common.pl.player.as_mut().unwrap().health.hurt.cooldown = 0;
                lp.common.pl.player.as_mut().unwrap().health.hurt.last_hurt = 0.0;

                // The permanent flag is not the abilities: set_invulnerable
                // leaves `Abilities.invulnerable` alone.
                assert!(game.entity_set_invulnerable(lp, player, true));
                assert!(
                    !lp.common.pl.player.as_ref().unwrap().invulnerable,
                    "the abilities are untouched"
                );
                game.mob_hits_player(lp, 5.0, [0.0; 3], "minecraft:player_attack");
                assert_eq!(
                    lp.common.pl.player.as_ref().unwrap().health.health(),
                    15.0,
                    "the flag refused the survival hit"
                );
                game.mob_hits_player_from(lp, 5.0, [0.0; 3], "minecraft:player_attack", true);
                assert_eq!(
                    lp.common.pl.player.as_ref().unwrap().health.health(),
                    10.0,
                    "and a creative player's hit passes the flag"
                );
                lp.common.pl.player.as_mut().unwrap().health.hurt.cooldown = 0;
                lp.common.pl.player.as_mut().unwrap().health.hurt.last_hurt = 0.0;

                // The ability flag is another gate (`Player.hurtServer`): even a
                // creative player's hit does not pass it, as in vanilla.
                lp.common.pl.player.as_mut().unwrap().invulnerable = true;
                game.mob_hits_player_from(lp, 5.0, [0.0; 3], "minecraft:player_attack", true);
                assert_eq!(
                    lp.common.pl.player.as_ref().unwrap().health.health(),
                    10.0,
                    "the ability flag holds even a creative hit back"
                );
            });
        });
    }

    /// #916, review: a non-mob's saved window counts down each tick, and the
    /// item damage path refuses by it.
    #[test]
    #[ignore = "daily"]
    fn a_non_mobs_saved_window_counts_down_and_refuses() {
        use sunrise_core::geometry::Vec3;
        super::super::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| {
                admit_stand(game, lp, 14, Vec3::new(0.5, 64.0, 0.5));
                let stand = game.entity(lp, 14).unwrap();
                assert!(game.entity_set_invulnerable_time(lp, stand, 20));
                // Entity.baseTick, over the saved tag.
                game.tick_saved_invulnerable_time(lp, 14);
                game.tick_saved_invulnerable_time(lp, 14);
                assert_eq!(game.entity_invulnerable_time(lp, stand), Some(18));
                // Down to zero it stays, and reads as no window.
                for _ in 0..18 {
                    game.tick_saved_invulnerable_time(lp, 14);
                }
                assert_eq!(game.entity_invulnerable_time(lp, stand), Some(0));
            });
        });
    }

    /// #916, coderabbit: an item outside the entity-ticking chunks does not
    /// tick, so its saved window does not count down in that pass — while
    /// one the pass reaches does.
    #[test]
    #[ignore = "daily"]
    fn an_item_outside_the_ticking_chunks_keeps_its_window() {
        use sunrise_items::items::ItemStack;
        use sunrise_sim::motion::PlayerMotion;
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                // A player's tickets: chunks out of the simulation distance
                // around them do not tick entities.
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
                game.update_chunk_tickets(lp);
                let stack = || ItemStack {
                    item: "minecraft:stone".into(),
                    count: 1,
                    damage: 0,
                    extra: None,
                };
                game.spawn_item(lp, stack(), [0.5, 64.0, 0.5], [0.0; 3], 10);
                let near_id = game.server.next_entity;
                // The far item's column is resident but outside every ticket.
                lp.common.lv.world.chunks.insert(
                    (6250, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(6250, 0)),
                );
                game.spawn_item(lp, stack(), [100000.5, 64.0, 0.5], [0.0; 3], 10);
                let far_id = game.server.next_entity;
                let near = game.entity(lp, near_id).unwrap();
                let far = game.entity(lp, far_id).unwrap();
                assert!(game.entity_set_invulnerable_time(lp, near, 5));
                assert!(game.entity_set_invulnerable_time(lp, far, 5));
                game.tick_entities_walk(lp, true).unwrap();
                assert_eq!(game.entity_invulnerable_time(lp, near), Some(4));
                assert_eq!(
                    game.entity_invulnerable_time(lp, far),
                    Some(5),
                    "outside the ticking chunks, the window holds"
                );
            });
        });
    }

    /// #916, review round 2: the piercing query is `Entity.isInvulnerable()`
    /// — the flag or the open window — for every kind that keeps either.
    #[test]
    #[ignore = "daily"]
    fn the_piercing_query_follows_the_flag_or_the_window_of_every_kind() {
        use sunrise_sim::motion::PlayerMotion;
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                admit_mob(game, lp, 300001, pig, Vec3::ZERO);
                let mob = game.entity(lp, 300001).unwrap();
                assert_eq!(
                    mob.invulnerable_to_piercing_weapon(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    Some(false)
                );
                // The window alone, without the flag, answers it.
                assert!(game.entity_set_invulnerable_time(lp, mob, 3));
                assert_eq!(
                    mob.invulnerable_to_piercing_weapon(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    Some(true)
                );
                // A player's flag, apart from the abilities.
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
                sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(
                    game, lp, 20, 123,
                );
                let player = game.entity(lp, 20).unwrap();
                assert!(game.entity_set_invulnerable(lp, player, true));
                assert_eq!(
                    player.invulnerable_to_piercing_weapon(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    Some(true)
                );
                // A saved kind's window, over its tags.
                admit_stand(game, lp, 14, Vec3::new(0.5, 64.0, 0.5));
                let stand = game.entity(lp, 14).unwrap();
                assert!(game.entity_set_invulnerable_time(lp, stand, 5));
                assert_eq!(
                    stand.invulnerable_to_piercing_weapon(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    Some(true)
                );
            });
        });
    }

    /// #916, review round 2: a player the flag or the window covers is no
    /// mob's target — the write handle's facts, the goal view, and
    /// `asValidTarget` behind both.
    #[test]
    #[ignore = "daily"]
    fn a_flagged_player_is_no_ones_target() {
        use sunrise_gameplay_common::game::commands_common::Target;
        use sunrise_sim::motion::PlayerMotion;
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let zombie = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                admit_mob(game, lp, 300001, zombie, Vec3::new(0.5, 64.0, 0.5));
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
                sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(
                    game, lp, 20, 123,
                );
                let player = game.entity(lp, 20).unwrap();
                let zombie_key = entity_key(lp, 300001).unwrap();
                let valid_target = |game: &ServerGame<'_>, lp: &ServerTurn| {
                    game.native_mob_valid_target(
                        lp,
                        sunrise_sim::mobs::mob_read(
                            &lp.common.lv.bodies.mobs,
                            &lp.common.lv.store,
                            zombie_key,
                        )
                        .unwrap(),
                        Target::Player,
                    )
                };
                // Survival and alive: a zombie takes the player as a target.
                assert!(valid_target(game, lp));
                // The flag alone, with every ability untouched, refuses it.
                assert!(game.entity_set_invulnerable(lp, player, true));
                assert!(
                    !lp.common.pl.player.as_ref().unwrap().invulnerable,
                    "the abilities stay untouched"
                );
                assert!(!valid_target(game, lp));
                assert!(
                    game.player_view(lp).unwrap().invulnerable,
                    "the goal view agrees"
                );
                // The window refuses it too, until it closes.
                assert!(game.entity_set_invulnerable(lp, player, false));
                assert!(game.entity_set_invulnerable_time(lp, player, 2));
                assert!(!valid_target(game, lp));
                assert!(game.entity_set_invulnerable_time(lp, player, 0));
                assert!(valid_target(game, lp));
            });
        });
    }

    /// #916, review round 2: a stand the flag or the window covers refuses a
    /// survival punch — no wobble, no break — while a creative player's hit
    /// passes both, as `DamageSource.isCreativePlayer` does.
    #[test]
    #[ignore = "daily"]
    fn a_saved_stand_refuses_the_punch_that_would_break_it() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let key = admit_stand(game, lp, 14, Vec3::new(0.5, 64.0, 0.5));
                let stand = game.entity(lp, 14).unwrap();
                // The window refuses even the first hit's wobble.
                assert!(game.entity_set_invulnerable_time(lp, stand, 5));
                assert!(!game.punch_armor_stand(lp, key));
                assert_eq!(lp.common.lv.bodies.armor_stands.iter().len(), 1);
                // The flag holds the breaking second hit back in survival.
                assert!(game.entity_set_invulnerable(lp, stand, true));
                assert!(!game.punch_armor_stand(lp, key));
                assert!(!game.punch_armor_stand(lp, key));
                assert_eq!(
                    lp.common.lv.bodies.armor_stands.iter().len(),
                    1,
                    "still standing"
                );
                // A creative player's hit passes the flag.
                lp.common.pl.creative = true;
                assert!(game.punch_armor_stand(lp, key));
                assert_eq!(lp.common.lv.bodies.armor_stands.iter().len(), 0);
            });
        });
    }

    /// #916, review round 2: the player's flag and window ride the save —
    /// `sync_level` writes them, `load_saved_state_once` reads them back.
    #[test]
    #[ignore = "daily"]
    fn the_players_flag_and_window_ride_the_save() {
        use sunrise_core::nbt::Tag;
        use sunrise_sim::motion::PlayerMotion;
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
                sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(
                    game, lp, 20, 123,
                );
                let player = game.entity(lp, 20).unwrap();
                assert!(game.entity_set_invulnerable(lp, player, true));
                assert!(game.entity_set_invulnerable_time(lp, player, 7));
                // Entity.saveWithoutId: the flag always, the window while open.
                game.sync_level(lp);
                let saved = game.level.player_extra.clone().unwrap();
                assert!(matches!(saved.get("Invulnerable"), Some(Tag::Byte(1))));
                assert!(matches!(saved.get("invulnerable_time"), Some(Tag::Int(7))));
                // A later load restores both onto the body.
                lp.common
                    .pl
                    .player
                    .as_mut()
                    .unwrap()
                    .health
                    .permanently_invulnerable = false;
                lp.common
                    .pl
                    .player
                    .as_mut()
                    .unwrap()
                    .health
                    .invulnerable_time = 0;
                let mut pending = true;
                lp.common
                    .pl
                    .player
                    .as_mut()
                    .unwrap()
                    .load_saved_state_once(&mut pending, &game.common.level)
                    .unwrap();
                assert!(
                    lp.common
                        .pl
                        .player
                        .as_ref()
                        .unwrap()
                        .health
                        .permanently_invulnerable
                );
                assert_eq!(game.entity_invulnerable_time(lp, player), Some(7));
            });
        });
    }

    /// #916, review round 2: the dragon's saved flag refuses `/damage`
    /// except from a creative player — the one refusal every saved kind
    /// shares (`saved_refuses_damage`).
    #[test]
    #[ignore = "daily"]
    fn the_dragons_saved_flag_refuses_all_but_a_creative_player() {
        use sunrise_gameplay_common::game::dragon_common::Dragon;
        use sunrise_sim::mobs::DamageKind;
        super::super::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let mut dragon = Dragon::new(
                    Vec3::ZERO,
                    0.0,
                    sunrise_level::random_source::fresh_entity_random(),
                );
                dragon.id = 15;
                game.admit_dragon(lp, dragon, None).unwrap();
                let entity = game.entity(lp, 15).unwrap();
                assert!(game.entity_set_invulnerable(lp, entity, true));

                // Match cmd_damage's normalized direct and causing player source.
                let source = (
                    Some(sunrise_gameplay_common::game::commands_common::Target::Player),
                    Some(sunrise_gameplay_common::game::commands_common::Target::Player),
                    None,
                );
                let before = lp
                    .common
                    .lv
                    .bodies
                    .dragons
                    .get(entity_key(lp, 15).unwrap())
                    .unwrap()
                    .health;
                // A survival player's blow: refused.
                lp.common.pl.creative = false;
                assert!(!game.command_damage_dragon(
                    lp,
                    15,
                    10.0,
                    "minecraft:generic",
                    DamageKind::Generic,
                    source,
                ));
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .dragons
                        .get(entity_key(lp, 15).unwrap())
                        .unwrap()
                        .health,
                    before
                );
                // A creative player's blow passes the flag (`isCreativePlayer`).
                lp.common.pl.creative = true;
                assert!(game.command_damage_dragon(
                    lp,
                    15,
                    10.0,
                    "minecraft:generic",
                    DamageKind::Generic,
                    source,
                ));
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .dragons
                        .get(entity_key(lp, 15).unwrap())
                        .unwrap()
                        .health
                        < before
                );
                // And the void needs no creative help (`#bypasses_invulnerability`).
                lp.common.pl.creative = false;
                assert!(game.command_damage_dragon(
                    lp,
                    15,
                    1000.0,
                    "minecraft:out_of_world",
                    DamageKind::OutOfWorld,
                    source,
                ));
            });
        });
    }
}
