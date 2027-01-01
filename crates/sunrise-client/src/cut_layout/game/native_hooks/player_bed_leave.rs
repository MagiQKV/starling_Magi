#![cfg(test)]

#[cfg(test)]
pub(crate) mod player_bed_leave_tests {

    use mod_api::{Hooks, ModEntry, PlayerBedLeaveEvent, ServerHost};
    use std::sync::{Arc, Mutex};
    use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    use sunrise_gameplay_common::game::native_server::NativeServerGameExt1;
    use sunrise_protocol::packets::play::{PlayerCommand, Serverbound};

    /// What each call heard: the two flags and where the player still slept.
    type Heard = Arc<Mutex<Vec<(bool, bool, Option<[i32; 3]>)>>>;
    /// Records each call; with `again`, also wakes the player itself.
    struct Wake(Heard, bool);
    #[mod_api::__subscriptions]
    impl Hooks for Wake {
        fn player_bed_leave(&self, host: &mut dyn ServerHost, event: &mut PlayerBedLeaveEvent<'_>) {
            let living = host
                .player(event.player)
                .and_then(|player| player.body(host))
                .and_then(|body| host.living(body.entity()));
            let pos = living.and_then(|living| living.sleeping_pos(host));
            let flags = (event.wake_immediately, event.update_level, pos);
            self.0.lock().unwrap().push(flags);
            if self.1
                && let Some(living) = living
            {
                living.stop_sleeping(host);
            }
        }
    }

    fn with_guests(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
        sunrise_gameplay::game::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|_game, lp| {
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
            });
            test(game);
        });
    }

    fn parts<'a>(
        game: &'a mut sunrise_gameplay::game::ServerGame<'_>,
        conn: u32,
    ) -> sunrise_sim::lan::BodyParts<'a> {
        let key = sunrise_gameplay::game::server_side::Players::key_of(
            game.server.lan.as_ref().unwrap(),
            conn,
        )
        .unwrap();
        game.server.players.get_mut(key).unwrap().body_parts()
    }

    fn mode_of<'a>(
        game: &'a sunrise_gameplay::game::ServerGame<'_>,
        conn: u32,
    ) -> sunrise_sim::lan::ModePartsRef<'a> {
        let key = sunrise_gameplay::game::server_side::Players::key_of(
            game.server.lan.as_ref().unwrap(),
            conn,
        )
        .unwrap();
        game.server.players.get(key).unwrap().mode_view()
    }

    fn in_bed(game: &mut sunrise_gameplay::game::ServerGame<'_>, conn: u32) {
        let key = sunrise_gameplay::game::server_side::Players::key_of(
            game.server.lan.as_ref().unwrap(),
            conn,
        )
        .unwrap();
        let mode = game.server.players.get_mut(key).unwrap().mode_parts();
        *mode.sleeping = Some([5, 64, 5]);
        *mode.sleep_timer = 10;
        let mut body = parts(game, conn);
        body.death.dead = false;
        body.body.set_health(20.0);
        body.death.death_time = 0;
        if let Some(motion) = body.body.motion_mut() {
            motion.health.dead = false;
        }
    }

    /// The morning wake is `(false, false)` and the Leave Bed packet
    /// `(false, true)`; both are heard while the guest still sleeps there.
    #[test]
    #[ignore = "daily"]
    fn bed_leave_carries_the_wake_flags_before_the_sleep_clears() {
        let heard = Heard::default();
        let mods: mod_api::Mods =
            vec![ModEntry::new("wake", Box::new(Wake(heard.clone(), false)))].into();
        mod_platform::testing::with_mods(mods, || {
            with_guests(|game| {
                game.with_turn(|game, lp| {
                    in_bed(game, 12);
                    game.wake_guests(lp);
                    assert_eq!(
                        std::mem::take(&mut *heard.lock().unwrap()),
                        [(false, false, Some([5, 64, 5]))]
                    );
                    in_bed(game, 12);
                    let id = game.command_guest(12).unwrap().entity_id;
                    let leave = PlayerCommand {
                        id,
                        action: 0,
                        data: 0,
                    };
                    game.lan_guest_packet(lp, 12, Serverbound::PlayerCommand(leave));
                    assert_eq!(
                        std::mem::take(&mut *heard.lock().unwrap()),
                        [(false, true, Some([5, 64, 5]))]
                    );
                    assert!(!mode_of(game, 12).is_sleeping());
                });
            });
        });
    }

    /// A listener that wakes the player itself (`stop_sleeping`) inside the
    /// event is not told again, and the guest wakes once, by its call.
    #[test]
    #[ignore = "daily"]
    fn a_listener_waking_the_player_again_is_told_once() {
        let heard = Heard::default();
        let mods: mod_api::Mods =
            vec![ModEntry::new("wake", Box::new(Wake(heard.clone(), true)))].into();
        mod_platform::testing::with_mods(mods, || {
            with_guests(|game| {
                game.with_turn(|game, lp| {
                    in_bed(game, 12);
                    let id = game.command_guest(12).unwrap().entity_id;
                    let leave = PlayerCommand {
                        id,
                        action: 0,
                        data: 0,
                    };
                    game.lan_guest_packet(lp, 12, Serverbound::PlayerCommand(leave));
                    assert_eq!(
                        std::mem::take(&mut *heard.lock().unwrap()),
                        [(false, true, Some([5, 64, 5]))]
                    );
                    assert!(!mode_of(game, 12).is_sleeping());
                    in_bed(game, 12);
                    game.wake_guests(lp);
                    assert_eq!(
                        std::mem::take(&mut *heard.lock().unwrap()),
                        [(false, false, Some([5, 64, 5]))]
                    );
                    assert!(!mode_of(game, 12).is_sleeping());
                });
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn guest_missing_bed_death_and_bed_rule_keep_their_distinct_literal_pairs() {
        let heard = Heard::default();
        let mods: mod_api::Mods =
            vec![ModEntry::new("wake", Box::new(Wake(heard.clone(), false)))].into();
        mod_platform::testing::with_mods(mods, || {
            with_guests(|game| {
                game.with_turn(|game, lp| {
                    let air = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:air")
                        .unwrap();
                    let bed = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:red_bed")
                        .unwrap();
                    game.set_day_time(&lp.common.lv, 13000);
                    assert!(game.bed_can_sleep_now(lp));
                    lp.common.lv.world.set(5, 64, 5, air).unwrap();
                    in_bed(game, 12);
                    game.guest_sleep_tick(lp, game.guest_index(12).unwrap(), true);
                    assert_eq!(
                        std::mem::take(&mut *heard.lock().unwrap()),
                        [(true, true, Some([5, 64, 5]))]
                    );
                    assert_eq!(mode_of(game, 12).sleep_timer, 0);
                    assert!(!mode_of(game, 12).is_sleeping());

                    lp.common.lv.world.set(5, 64, 5, bed).unwrap();
                    in_bed(game, 12);
                    {
                        let mut body = parts(game, 12);
                        body.death.dead = true;
                        body.body.set_health(0.0);
                    }
                    game.guest_sleep_tick(lp, game.guest_index(12).unwrap(), true);
                    assert_eq!(
                        std::mem::take(&mut *heard.lock().unwrap()),
                        [(true, true, Some([5, 64, 5]))]
                    );
                    assert_eq!(mode_of(game, 12).sleep_timer, 0);

                    game.set_day_time(&lp.common.lv, 6000);
                    assert!(!game.bed_can_sleep_now(lp));
                    in_bed(game, 12);
                    game.guest_sleep_tick(lp, game.guest_index(12).unwrap(), true);
                    assert_eq!(
                        std::mem::take(&mut *heard.lock().unwrap()),
                        [(false, true, Some([5, 64, 5]))]
                    );
                    assert_eq!(mode_of(game, 12).sleep_timer, 100);
                    // A missing bed at daytime is still a generic wake, not a
                    // bed-rule refusal just because sleeping would be disallowed.
                    lp.common.lv.world.set(5, 64, 5, air).unwrap();
                    in_bed(game, 12);
                    game.guest_sleep_tick(lp, game.guest_index(12).unwrap(), true);
                    assert_eq!(
                        std::mem::take(&mut *heard.lock().unwrap()),
                        [(true, true, Some([5, 64, 5]))]
                    );
                    assert_eq!(mode_of(game, 12).sleep_timer, 0);
                });
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn acting_missing_bed_death_and_generic_stop_are_immediate_before_clear() {
        let heard = Heard::default();
        let mods: mod_api::Mods =
            vec![ModEntry::new("wake", Box::new(Wake(heard.clone(), false)))].into();
        mod_platform::testing::with_mods(mods, || {
            with_guests(|game| {
                game.with_turn(|game, lp| {
                    let air = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:air")
                        .unwrap();
                    let bed = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:red_bed")
                        .unwrap();
                    game.set_day_time(&lp.common.lv, 13000);
                    lp.common.lv.world.set(5, 64, 5, air).unwrap();
                    in_bed(game, 12);
                    game.as_player(lp, 12, |game, lp| game.tick_sleep(lp));
                    assert_eq!(
                        std::mem::take(&mut *heard.lock().unwrap()),
                        [(true, true, Some([5, 64, 5]))]
                    );
                    assert_eq!(mode_of(game, 12).sleep_timer, 0);

                    lp.common.lv.world.set(5, 64, 5, bed).unwrap();
                    in_bed(game, 12);
                    game.as_player(lp, 12, |game, lp| {
                        lp.common
                            .pl
                            .player
                            .as_mut()
                            .unwrap()
                            .set_health(0.0, false)
                            .unwrap();
                        game.tick_sleep(lp);
                    });
                    assert_eq!(
                        std::mem::take(&mut *heard.lock().unwrap()),
                        [(true, true, Some([5, 64, 5]))]
                    );
                    assert_eq!(mode_of(game, 12).sleep_timer, 0);

                    for acting in [false, true] {
                        in_bed(game, 12);
                        let uuid = game.command_guest(12).unwrap().uuid;
                        let body = game
                            .player(lp, uuid)
                            .unwrap()
                            .body(&sunrise_gameplay::game::server_side::ServerAtRef {
                                g: game,
                                lp: &*lp,
                            })
                            .unwrap();
                        let living = game.living(lp, body.entity()).unwrap();
                        if acting {
                            game.as_player(lp, 12, |game, lp| {
                                assert!(game.living_stop_sleeping(lp, living))
                            });
                        } else {
                            assert!(game.living_stop_sleeping(lp, living));
                        }
                        assert_eq!(
                            std::mem::take(&mut *heard.lock().unwrap()),
                            [(true, true, Some([5, 64, 5]))]
                        );
                        assert_eq!(mode_of(game, 12).sleep_timer, 0);
                        assert!(!mode_of(game, 12).is_sleeping());
                    }
                })
            })
        });
    }
    #[test]
    #[ignore = "daily"]
    fn guest_wake_counters_match_the_same_reasons_without_listeners() {
        mod_platform::testing::with_mods(Vec::new().into(), || {
            with_guests(|game| {
                game.with_turn(|game, lp| {
                    let air = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:air")
                        .unwrap();
                    let bed = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:red_bed")
                        .unwrap();
                    for (state, time, expected) in
                        [(air, 13000, 0), (air, 6000, 0), (bed, 6000, 100)]
                    {
                        lp.common.lv.world.set(5, 64, 5, state).unwrap();
                        game.set_day_time(&lp.common.lv, time);
                        in_bed(game, 12);
                        game.guest_sleep_tick(lp, game.guest_index(12).unwrap(), true);
                        let mode = mode_of(game, 12);
                        assert!(!mode.is_sleeping());
                        assert_eq!(mode.sleep_timer, expected);
                    }
                })
            })
        });
    }
}
