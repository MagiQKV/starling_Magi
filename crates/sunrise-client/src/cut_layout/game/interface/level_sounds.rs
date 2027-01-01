#![cfg(test)]

#[cfg(test)]
pub(crate) mod tests {
    use super::super::native_entity_refs::tests::{with_game, with_resident_game};
    use mod_api::{HostSide, SoundSource};
    use std::sync::{Arc, Mutex};
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::server_side::lan::LanSettings;
    use sunrise_gameplay_common::game::creatures::ModGameExt1;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    use sunrise_protocol::packets::play::Clientbound;
    use sunrise_sim::lan::{NetConfig, hub::HubConfig};
    use sunrise_sim::mobs::{Mob, MobEvent};
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
    };
    use {
        sunrise_gameplay_common::game::server_side::native_sound_refs::tests::guest,
        sunrise_gameplay_common::game::server_side::native_sound_refs::tests::packets,
    };

    /// Quietens and moves the locked chest, cancels the pig, and turns a
    /// sound bound to an entity into a cow's; logs what it was asked.
    struct Sounds(Arc<Mutex<Vec<(&'static str, String, Option<u32>)>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Sounds {
        fn play_level_sound_at_position(
            &self,
            host: HostSide<'_>,
            e: &mut mod_api::PlayLevelSoundAtPositionEvent,
        ) -> mod_api::Flow {
            assert!(matches!(host, HostSide::Server(_)));
            self.0
                .lock()
                .unwrap()
                .push(("position", e.sound.to_string(), None));
            match e.sound.to_string().as_str() {
                "minecraft:block.chest.locked" => {
                    assert_eq!((e.original_volume, e.original_pitch), (1.0, 1.0));
                    (e.volume, e.pitch, *e.source) = (0.25, 2.0, SoundSource::Ambient);
                    mod_api::Flow::Continue
                }
                "minecraft:entity.pig.ambient" => mod_api::Flow::Cancel,
                _ => mod_api::Flow::Continue,
            }
        }
        fn play_level_sound_at_entity(
            &self,
            host: HostSide<'_>,
            e: &mut mod_api::PlayLevelSoundAtEntityEvent,
        ) -> mod_api::Flow {
            assert!(matches!(host, HostSide::Server(_)));
            self.0
                .lock()
                .unwrap()
                .push(("entity", e.sound.to_string(), Some(e.entity.id().get())));
            *e.sound = mod_api::Identifier::parse("minecraft:entity.cow.ambient").unwrap();
            mod_api::Flow::Continue
        }
    }

    /// Opens the world to the network in place, with no one joined yet.
    fn host(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ) {
        let net = NetConfig {
            listen: false,
            announce: false,
            lod_distance: 0,
            ..NetConfig::lan(0, String::new(), 3)
        };
        let config = HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            allow_flight: true,
            seed: 0,
            max_players: 3,
            integrated: true,
            levels: game.server.level_shapes.clone(),
            level_seeds: game.server.levels.0.runtime.seeds(),
        };
        let settings = LanSettings {
            port: 0,
            guest_commands: false,
            force_game_mode: false,
        };
        game.lan_host(lp, settings, net, config).unwrap();
    }

    /// The live entity `id` names in this level.
    fn entity_key(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<EntityKey> {
        lp.common
            .lv
            .store
            .by_id(mod_api::EntityId::new(id)?)?
            .entity_key()
    }

    #[test]
    #[ignore = "daily"]
    fn experience_level_up_reaches_only_the_gaining_players_level() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                host(game, lp);
                let overworld = lp.common.lv.dim();
                let nether = sunrise_gameplay_common::game::Dim::Nether;
                game.set_root_dim(lp, nether).unwrap();
                game.set_root_dim(lp, overworld).unwrap();

                let at = [1.0, 64.0, 2.0];
                let (mut target, rx_target) = guest(21, 21, at);
                target.dimension = nether.id().into();
                let (mut nearby, rx_nearby) = guest(22, 22, at);
                nearby.dimension = nether.id().into();
                let (mut caller, rx_caller) = guest(23, 23, at);
                target.player = sunrise_sim::lan::PlayerSlab::allocate(
                    &mut game.server.players,
                    sunrise_sim::lan::ActorIdentity {
                        conn: target.conn,
                        uuid: target.uuid,
                        entity_id: target.entity_id,
                        fake: target.is_fake(),
                        name: target.name.as_str().into(),
                    },
                )
                .unwrap();
                game.server
                    .players
                    .get_mut(target.player)
                    .unwrap()
                    .common
                    .experience
                    .level = 4;
                nearby.player = sunrise_sim::lan::PlayerSlab::allocate(
                    &mut game.server.players,
                    sunrise_sim::lan::ActorIdentity {
                        conn: nearby.conn,
                        uuid: nearby.uuid,
                        entity_id: nearby.entity_id,
                        fake: nearby.is_fake(),
                        name: nearby.name.as_str().into(),
                    },
                )
                .unwrap();
                caller.player = sunrise_sim::lan::PlayerSlab::allocate(
                    &mut game.server.players,
                    sunrise_sim::lan::ActorIdentity {
                        conn: caller.conn,
                        uuid: caller.uuid,
                        entity_id: caller.entity_id,
                        fake: caller.is_fake(),
                        name: caller.name.as_str().into(),
                    },
                )
                .unwrap();
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .extend([target, nearby, caller], &mut game.server.players);
                game.as_player(lp, 21, |_game, lp| {
                    for _ in 0..101 {
                        lp.pl.level_up_sound.tick();
                    }
                })
                .unwrap();

                let host: &mut dyn mod_api::ServerHost =
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
                let target = host.player(21).unwrap();
                assert!(target.give_experience_points(host, 15));
                assert_eq!(target.experience(host).unwrap().level, 5);
                assert_eq!(lp.common.lv.dim(), overworld);
                game.lan_broadcast_effects(lp);
                game.flush_native_sounds(lp);
                let id = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .sync_data()
                    .id("minecraft:sound_event", "minecraft:entity.player.levelup")
                    .unwrap();

                for rx in [&rx_target, &rx_nearby] {
                    let sounds: Vec<_> = packets(rx)
                        .into_iter()
                        .filter_map(|packet| match packet {
                            Clientbound::Sound(sound) => Some(sound),
                            _ => None,
                        })
                        .collect();
                    let [sound] = sounds.as_slice() else {
                        panic!("expected one nether sound")
                    };
                    assert_eq!(sound.sound, (id, None));
                    assert_eq!((sound.x, sound.y, sound.z), (8, 512, 16));
                    assert_eq!((sound.volume, sound.pitch), (0.125, 1.0));
                    assert_eq!(sound.source, SoundSource::Players.index() as i32);
                }
                assert!(
                    !packets(&rx_caller)
                        .iter()
                        .any(|p| matches!(p, Clientbound::Sound(_)))
                );
            });
        });
    }

    /// Vanilla's `playSound(except, entity, ...)` sites ask
    /// `play_level_sound_at_entity` with their entity, at the end of the
    /// tick, in vanilla's source: a goat's ram (the mobs' `BoundSound`) and
    /// a dispenser shearing a snow golem. Each reaches the players once.
    #[test]
    #[ignore = "daily"]
    fn entity_bound_sites_ask_at_their_entity() {
        let heard = Arc::default();
        let mods = vec![mod_api::ModEntry::new(
            "sounds",
            Box::new(Sounds(Arc::clone(&heard))),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    host(game, lp);
                    let key = (0, 0);
                    if !lp.common.lv.world.chunks.contains_key(&key) {
                        let chunk = sunrise_level::chunk::Chunk::with_layout(
                            0,
                            0,
                            lp.common.lv.world.layout(),
                        );
                        lp.common.lv.world.chunks.insert(key, Arc::new(chunk));
                    }
                    let (mut a, rx) = guest(21, 21, [1.0, 64.0, 2.0]);
                    a.player = sunrise_sim::lan::PlayerSlab::allocate(
                        &mut game.server.players,
                        sunrise_sim::lan::ActorIdentity {
                            conn: a.conn,
                            uuid: a.uuid,
                            entity_id: a.entity_id,
                            fake: a.is_fake(),
                            name: a.name.as_str().into(),
                        },
                    )
                    .unwrap();
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .push(a, &mut game.server.players);
                    let mob = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                               lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                               id,
                               kind: &str,
                               x| {
                        let kind = game.res.mob_types().get(kind).unwrap().clone();
                        let mob = Mob::new(kind, 0.0);
                        let base = EntityBase::new(
                            mod_api::EntityId::new(id).unwrap(),
                            mob.kind.type_key,
                            [0, 0, 0, id as i32],
                            Vec3::new(x, 64.0, 2.0),
                            DEFAULT_MAX_AIR,
                        );
                        game.admit_new_mob(lp, base, ColdBase::new(), mob);
                    };
                    mob(game, lp, 50, "minecraft:goat", 2.0);
                    mob(game, lp, 51, "minecraft:snow_golem", 4.0);

                    // RamTarget: level.playSound(null, goat, RAM_IMPACT, NEUTRAL, 1, 1).
                    let goat = lp
                        .common
                        .lv
                        .store
                        .base(entity_key(lp, 50).unwrap())
                        .unwrap();
                    let ram = MobEvent::bound_sound(
                        goat,
                        "entity.goat.ram_impact",
                        SoundSource::Neutral,
                        1.0,
                        1.0,
                    );
                    game.handle_mob_events(lp, vec![ram]).unwrap();
                    // SnowGolem.shear from a dispenser: BLOCKS.
                    let shears = sunrise_items::items::ItemStack::new("minecraft:shears", 1);
                    assert!(game.shear_entity(lp, (4, 64, 2), &shears).unwrap());
                    assert!(
                        heard.lock().unwrap().is_empty(),
                        "asked at the end of the tick"
                    );
                    assert!(
                        game.server.pending_sounds.is_empty(),
                        "not also sent as a positional sound"
                    );

                    game.lan_broadcast_effects(lp);
                    assert_eq!(
                        *heard.lock().unwrap(),
                        [
                            (
                                "entity",
                                "minecraft:entity.goat.ram_impact".into(),
                                Some(50)
                            ),
                            (
                                "entity",
                                "minecraft:entity.snow_golem.shear".into(),
                                Some(51)
                            ),
                        ]
                    );
                    // The mod made both a cow's; the sources stay vanilla's.
                    let sources: Vec<_> = packets(&rx)
                        .into_iter()
                        .filter_map(|p| match p {
                            Clientbound::Sound(p) => Some(p.source),
                            _ => None,
                        })
                        .collect();
                    assert_eq!(
                        sources,
                        [SoundSource::Neutral as i32, SoundSource::Blocks as i32]
                    );
                    assert!(game.server.bound_sounds.is_empty());
                });
            });
        });
    }

    /// `PlayLevelSoundEvent`: the tick's sounds are asked at a position, a
    /// sound bound to an entity at that entity; the players get the mod's
    /// sound, and none for a cancelled one.
    #[test]
    #[ignore = "daily"]
    fn a_mod_changes_and_cancels_level_sounds() {
        let heard = Arc::default();
        let mods = vec![mod_api::ModEntry::new(
            "sounds",
            Box::new(Sounds(Arc::clone(&heard))),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_resident_game(|game| {
                game.with_turn(|game, lp| {
                    let net = NetConfig {
                        listen: false,
                        announce: false,
                        lod_distance: 0,
                        ..NetConfig::lan(0, String::new(), 3)
                    };
                    let config = HubConfig {
                        default_game_mode: 0,
                        guest_commands: false,
                        force_game_mode: false,
                        hardcore: false,
                        view_distance: 2,
                        simulation_distance: 2,
                        allow_flight: true,
                        seed: 0,
                        max_players: 3,
                        integrated: true,
                        levels: game.server.level_shapes.clone(),
                        level_seeds: game.server.levels.0.runtime.seeds(),
                    };
                    let settings = LanSettings {
                        port: 0,
                        guest_commands: false,
                        force_game_mode: false,
                    };
                    game.lan_host(lp, settings, net, config).unwrap();
                    let (mut a, rx) = guest(21, 21, [1.0, 64.0, 2.0]);
                    a.player = sunrise_sim::lan::PlayerSlab::allocate(
                        &mut game.server.players,
                        sunrise_sim::lan::ActorIdentity {
                            conn: a.conn,
                            uuid: a.uuid,
                            entity_id: a.entity_id,
                            fake: a.is_fake(),
                            name: a.name.as_str().into(),
                        },
                    )
                    .unwrap();
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .push(a, &mut game.server.players);
                    let (mut b, rx_b) = guest(22, 22, [1.0, 64.0, 3.0]);
                    b.player = sunrise_sim::lan::PlayerSlab::allocate(
                        &mut game.server.players,
                        sunrise_sim::lan::ActorIdentity {
                            conn: b.conn,
                            uuid: b.uuid,
                            entity_id: b.entity_id,
                            fake: b.is_fake(),
                            name: b.name.as_str().into(),
                        },
                    )
                    .unwrap();
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .push(b, &mut game.server.players);
                    let at = [2.0, 64.0, 2.0];

                    // The tick's sounds, at their positions.
                    game.server.pending_sounds.extend(
                        [
                            "minecraft:block.chest.locked",
                            "minecraft:entity.pig.ambient",
                        ]
                        .into_iter()
                        .map(|event| {
                            sunrise_game_data::sound_source::ServerSound {
                                event: event.into(),
                                position: at,
                                volume: 1.0,
                                pitch: 1.0,
                                source: SoundSource::Blocks as usize,
                                entity: None,
                                except_entity: None,
                                seed: None,
                            }
                        }),
                    );
                    game.lan_broadcast_effects(lp);
                    let got = packets(&rx);
                    assert_eq!(got.len(), 1, "the pig is cancelled");
                    let Clientbound::Sound(p) = &got[0] else {
                        panic!("expected a sound")
                    };
                    assert_eq!((p.volume, p.pitch), (0.25, 2.0));
                    assert_eq!(p.source, SoundSource::Ambient as i32);

                    // A mod's sound bound to a cow, asked at the cow.
                    let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
                    let mob = Mob::new(kind, 0.0);
                    let base = EntityBase::new(
                        mod_api::EntityId::new(40).unwrap(),
                        mob.kind.type_key,
                        [0, 0, 0, 40],
                        Vec3::new(2.0, 64.0, 2.0),
                        DEFAULT_MAX_AIR,
                    );
                    game.admit_new_mob(lp, base, ColdBase::new(), mob);
                    let cow = game.entity(lp, 40).unwrap();
                    assert!(game.entity_play_bound_sound(
                        lp,
                        cow,
                        "minecraft:entity.player.burp",
                        SoundSource::Neutral,
                        1.0,
                        1.0
                    ));
                    game.flush_native_sounds(lp);
                    let got = packets(&rx);
                    assert_eq!(got.len(), 1);
                    let Clientbound::SoundEntity(p) = &got[0] else {
                        panic!("expected a bound sound")
                    };
                    assert_eq!(p.id, 40);
                    let cow_ambient = game.server.lan.as_ref().unwrap().hub.sound_packet(
                        "minecraft:entity.cow.ambient",
                        at,
                        1.0,
                        1.0,
                        0,
                        0,
                    );
                    let Clientbound::Sound(expected) = cow_ambient else {
                        panic!("expected a sound")
                    };
                    assert_eq!(format!("{:?}", p.sound), format!("{:?}", expected.sound));

                    // `Player.playSound` for the first guest (eating): the other
                    // guest hears it, and the mods were asked first.
                    game.as_player(lp, 21, |_game, lp| {
                        lp.pl.out.player_sounds.push((
                            "minecraft:entity.generic.eat".into(),
                            at,
                            1.0,
                            1.0,
                        ));
                    })
                    .unwrap();
                    let got = packets(&rx_b);
                    let Some(Clientbound::Sound(p)) = got.last() else {
                        panic!("expected the guest's sound")
                    };
                    assert_eq!(p.source, SoundSource::Players as i32);
                    assert!(packets(&rx).is_empty(), "not the guest who made it");

                    assert_eq!(
                        *heard.lock().unwrap(),
                        [
                            ("position", "minecraft:block.chest.locked".into(), None),
                            ("position", "minecraft:entity.pig.ambient".into(), None),
                            ("entity", "minecraft:entity.player.burp".into(), Some(40)),
                            ("position", "minecraft:entity.generic.eat".into(), None),
                        ]
                    );
                });
            });
        });
    }
}
