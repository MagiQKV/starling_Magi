#![cfg(test)]

#[cfg(test)]
mod tests {
    use mod_api::{
        DimensionKey, Hooks, LevelRef, ModEntry, ServerHost, WorldBorderBoundsChangeFinishEvent,
        WorldBorderBoundsChangedEvent, WorldBorderCenterChangedEvent, WorldEpoch,
    };
    use std::sync::{Arc, Mutex, mpsc};
    use sunrise_gameplay::game::{
        native_entity_refs::tests::run_fresh_cases, native_guest_turn_tests::with_guests,
    };
    use sunrise_gameplay_common::game::Dim;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    use sunrise_protocol::{buf::Reader, packets::play::Clientbound as C};
    use sunrise_sim::lan::{Out, PlayerSender};

    #[derive(Debug, PartialEq)]
    enum Notice {
        Center(LevelRef),
        Start(LevelRef, Option<i64>),
        Finish(LevelRef, Option<[f64; 4]>),
    }

    struct Observe(Arc<Mutex<Vec<Notice>>>);

    #[mod_api::__subscriptions]
    impl Hooks for Observe {
        fn world_border_center_changed(
            &self,
            _: &mut dyn ServerHost,
            event: &mut WorldBorderCenterChangedEvent,
        ) {
            self.0.lock().unwrap().push(Notice::Center(event.level));
        }

        fn world_border_bounds_changed(
            &self,
            _: &mut dyn ServerHost,
            event: &mut WorldBorderBoundsChangedEvent,
        ) {
            self.0
                .lock()
                .unwrap()
                .push(Notice::Start(event.level, event.lerp_ticks));
        }

        fn world_border_bounds_change_finish(
            &self,
            host: &mut dyn ServerHost,
            event: &mut WorldBorderBoundsChangeFinishEvent,
        ) {
            self.0
                .lock()
                .unwrap()
                .push(Notice::Finish(event.level, event.level.world_border(host)));
        }
    }

    #[derive(Debug, PartialEq)]
    enum Packet {
        Center(f64, f64),
        Size(f64),
        Lerp(f64, f64, i64),
        WarningBlocks(i32),
        WarningTime(i32),
    }

    fn border_packets(receiver: &mpsc::Receiver<Out>) -> Vec<Packet> {
        let mut packets = Vec::new();
        for out in receiver.try_iter() {
            let bodies = match out {
                Out::Packet(body) => vec![body],
                Out::Packets(bodies) => bodies,
                Out::Disconnect(_) => panic!("unexpected disconnect"),
            };
            for body in bodies {
                let mut reader = Reader::new(&body);
                let id = reader.varint().unwrap();
                packets.extend(match C::decode(id, reader.rest()).unwrap() {
                    C::SetBorderCenter(p) => Some(Packet::Center(p.x, p.z)),
                    C::SetBorderSize(p) => Some(Packet::Size(p.size)),
                    C::SetBorderLerpSize(p) => {
                        Some(Packet::Lerp(p.old_size, p.new_size, p.lerp_time))
                    }
                    C::SetBorderWarningDistance(p) => Some(Packet::WarningBlocks(p.blocks)),
                    C::SetBorderWarningDelay(p) => Some(Packet::WarningTime(p.delay)),
                    _ => None,
                });
            }
        }
        packets
    }

    #[test]
    #[ignore = "daily"]
    fn border_setters_notify_the_named_level() {
        if run_fresh_cases(
            "cut_layout::game::server_side::native_level_border::tests::border_setters_notify_the_named_level",
            "SUNRISE_BORDER_SETTERS_CHILD",
            &["level-routes"],
        ) {
            return;
        }
        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new(
            "border_observer",
            Box::new(Observe(heard.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_guests(|game| {
                game.with_turn(|game, lp| {
                    {
                        let _fixture_root = game.options.game_dir.clone().unwrap();
                        game.server.session.install_fixture_root(_fixture_root);
                    }
                    game.set_root_dim(lp, Dim::Nether).unwrap();
                    game.set_root_dim(lp, Dim::Overworld).unwrap();
                    let overworld = game.level(lp, Dim::Overworld.id()).unwrap();
                    let nether = game.level(lp, Dim::Nether.id()).unwrap();
                    let stale = LevelRef::new(
                        WorldEpoch::new(nether.epoch().get() + 1),
                        nether.dimension(),
                    );
                    let old_generation = LevelRef::with_generation(
                        nether.epoch(),
                        nether.dimension(),
                        nether.generation() + 1,
                    );
                    let unopened = LevelRef::new(nether.epoch(), DimensionKey::END);
                    let hub = &mut game.server.lan.as_mut().unwrap().hub;
                    let [overworld_guest, nether_guest] = [(12, Dim::Overworld), (13, Dim::Nether)]
                        .map(|(conn, dim)| {
                            let (tx, rx) = mpsc::channel();
                            hub.update_guest(conn, |guest| {
                                guest.dimension = dim.id().to_owned();
                                guest.sender = PlayerSender::new(tx, Arc::default());
                            })
                            .unwrap();
                            rx
                        });

                    game.as_console(lp, |game, lp| {
                        assert!(game.run_command(lp, "worldborder set 20"));
                        assert!(!game.run_command(lp, "worldborder set 20"));
                        assert!(!game.run_command(lp, "worldborder set 0.5"));
                        assert!(game.run_command(lp, "worldborder center 2.5 -4.5"));
                        assert!(!game.run_command(lp, "worldborder center 2.5 -4.5"));
                        assert!(game.run_command(lp, "worldborder warning distance 8"));
                        assert!(game.run_command(lp, "worldborder warning time 40t"));
                        assert!(game.run_command(lp, "worldborder damage amount 2"));
                        assert!(game.run_command(lp, "worldborder damage buffer 3"));
                    });
                    assert!(
                        overworld.set_world_border_center(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            [2.5, -4.5]
                        ),
                        "equal center still notifies"
                    );
                    assert!(nether.set_world_border_center(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        [10.0, 20.0]
                    ));
                    assert!(nether.set_world_border_size(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        0.5,
                        -1
                    ));
                    assert_eq!(
                        nether.world_border(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some([9.75, 19.75, 10.25, 20.25])
                    );
                    assert!(!nether.set_world_border_center(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        [f64::NAN, 0.0]
                    ));
                    assert!(!stale.set_world_border_center(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        [0.0, 0.0]
                    ));
                    assert!(!old_generation.set_world_border_warning(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        10,
                        10
                    ));
                    assert!(!nether.set_world_border_size(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        -4.0,
                        0
                    ));
                    assert!(!nether.set_world_border_size(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        f64::INFINITY,
                        2
                    ));
                    assert!(!unopened.set_world_border_size(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        100.0,
                        0
                    ));
                    assert_eq!(
                        stale.world_border(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        None
                    );
                    assert_eq!(
                        nether.world_border(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some([9.75, 19.75, 10.25, 20.25])
                    );
                    assert!(
                        nether.set_world_border_size(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            0.5,
                            9
                        ),
                        "timed equal size is a start"
                    );
                    assert!(nether.set_world_border_size(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        4.5,
                        2
                    ));
                    assert!(nether.set_world_border_damage(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        -0.5,
                        -3.0
                    ));
                    assert!(!nether.set_world_border_damage(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        7.0,
                        f64::NAN
                    ));
                    assert!(nether.set_world_border_warning(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        -1,
                        -2
                    ));
                    assert_eq!(lp.common.lv.dim(), Dim::Overworld);
                    assert_eq!(
                        overworld.world_border(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some([-7.5, -14.5, 12.5, 5.5])
                    );
                    assert_eq!(
                        (
                            lp.common.lv.border.damage_per_block,
                            lp.common.lv.border.safe_zone
                        ),
                        (2.0, 3.0)
                    );
                    let parked = game
                        .server
                        .levels
                        .0
                        .home(Dim::Nether)
                        .map(|l| &l.common.border)
                        .unwrap();
                    assert_eq!(
                        (
                            parked.size(),
                            parked.target_size(),
                            parked.remaining_ticks()
                        ),
                        (0.5, 4.5, 2)
                    );
                    assert_eq!((parked.damage_per_block, parked.safe_zone), (-0.5, -3.0));
                    assert_eq!((parked.warning_distance, parked.warning_time), (-1, -2));
                    assert_eq!(
                        overworld.world_border_damage(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                        ),
                        Some((2.0, 3.0))
                    );
                    assert_eq!(
                        overworld.world_border_warning(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                        ),
                        Some((8, 40))
                    );
                    assert_eq!(
                        nether.world_border_damage(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                        ),
                        Some((-0.5, -3.0))
                    );
                    assert_eq!(
                        nether.world_border_warning(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                        ),
                        Some((-1, -2))
                    );
                    assert_eq!(
                        stale.world_border_damage(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                        ),
                        None
                    );
                    assert_eq!(
                        unopened.world_border_warning(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                        ),
                        None
                    );
                    assert_eq!(
                        *heard.lock().unwrap(),
                        [
                            Notice::Start(overworld, None),
                            Notice::Center(overworld),
                            Notice::Center(overworld),
                            Notice::Center(nether),
                            Notice::Start(nether, None),
                            Notice::Start(nether, Some(9)),
                            Notice::Start(nether, Some(2))
                        ],
                    );
                    assert_eq!(
                        border_packets(&overworld_guest),
                        [
                            Packet::Size(20.0),
                            Packet::Center(2.5, -4.5),
                            Packet::WarningBlocks(8),
                            Packet::WarningTime(40),
                            Packet::Center(2.5, -4.5)
                        ],
                    );
                    assert_eq!(
                        border_packets(&nether_guest),
                        [
                            Packet::Center(10.0, 20.0),
                            Packet::Size(0.5),
                            Packet::Lerp(0.5, 0.5, 0),
                            Packet::Lerp(0.5, 4.5, 2),
                            Packet::WarningBlocks(-1),
                            Packet::WarningTime(-2)
                        ],
                    );

                    heard.lock().unwrap().clear();
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .update_guest(13, |guest| {
                            guest.dimension = Dim::Overworld.id().to_owned();
                        })
                        .unwrap();
                    assert_eq!(game.levels_to_tick(lp), [Dim::Overworld]);
                    game.tick_server(lp, false).unwrap();
                    assert!(heard.lock().unwrap().is_empty());
                    assert_eq!(
                        game.server
                            .levels
                            .0
                            .home(Dim::Nether)
                            .map(|l| &l.common.border)
                            .unwrap()
                            .remaining_ticks(),
                        1,
                    );
                    game.tick_server(lp, false).unwrap();
                    game.tick_server(lp, false).unwrap();
                    assert_eq!(lp.common.lv.dim(), Dim::Overworld);
                    assert_eq!(game.levels_to_tick(lp), [Dim::Overworld]);
                    assert_eq!(
                        *heard.lock().unwrap(),
                        [Notice::Finish(nether, Some([7.75, 17.75, 12.25, 22.25]))]
                    );
                    assert!(border_packets(&overworld_guest).is_empty());
                    assert!(border_packets(&nether_guest).is_empty());
                });
            })
        });
    }
}
