#![cfg(test)]
#[cfg(test)]
pub(crate) mod tests {

    use mod_api::__private::game::Fields;
    use sunrise_gameplay_common::game::native_player_death::tests::at;

    use sunrise_gameplay_common::game::native_player_death::tests::new_guest;

    use sunrise_gameplay::game::native_player_death::tests::add_guest;

    use super::super::native_entity_refs::tests::with_game;

    use mod_api::{GlobalPos, Identifier};

    use sunrise_core::position::BlockPos;

    type LastDeath = Option<(String, [i32; 3])>;

    fn last_death<'a>(
        game: &'a sunrise_gameplay::game::ServerGame<'_>,
        index: usize,
    ) -> &'a LastDeath {
        let key = game.server.lan.as_ref().unwrap().hub.guests[index].player;
        &game.server.players.get(key).unwrap().server.data.last_death
    }

    fn set_last_death(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        index: usize,
        value: LastDeath,
    ) {
        let key = game.server.lan.as_ref().unwrap().hub.guests[index].player;
        game.server
            .players
            .get_mut(key)
            .unwrap()
            .server
            .data
            .last_death = value;
    }

    #[test]
    #[ignore = "daily"]
    fn a_players_last_death_location_reads_from_their_record() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let player = add_guest(game, lp);
                // Never died.
                assert_eq!(
                    player.last_death_location(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    None
                );

                // A death records the level and block (`ServerPlayer.die`).
                set_last_death(game, 0, Some(("minecraft:overworld".into(), [4, 70, -9])));
                assert_eq!(
                    player.last_death_location(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(at([4, 70, -9]))
                );

                // The setter stores it, and None forgets it.
                assert!(player.set_last_death_location(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(at([1, 2, 3]))
                ));
                assert_eq!(
                    last_death(game, 0),
                    &Some(("minecraft:overworld".into(), [1, 2, 3]))
                );
                assert_eq!(
                    player.last_death_location(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(at([1, 2, 3]))
                );
                assert!(player.set_last_death_location(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    None
                ));
                assert_eq!(
                    player.last_death_location(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    None
                );

                // A player who is not online here, and a handle of another
                // player's id, read nothing.
                let stale = mod_api::__private::game::player_ref(
                    player.fields().epoch,
                    mod_api::PlayerRecord::new(player.fields().record.get() + 1).unwrap(),
                    player.uuid(),
                );
                set_last_death(game, 0, Some(("minecraft:overworld".into(), [1, 2, 3])));
                assert_eq!(
                    stale.last_death_location(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    None
                );
                assert!(!stale.set_last_death_location(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    None
                ));
                {
                    let value = false;
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(0, |guest| guest.placed = value);
                }
                assert_eq!(
                    player.last_death_location(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    None
                );
                {
                    let value = true;
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(0, |guest| guest.placed = value);
                }

                // Raw saved data crosses the Identifier boundary only here.
                set_last_death(game, 0, Some(("not a dimension key".into(), [1, 2, 3])));
                assert_eq!(
                    player.last_death_location(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    None
                );
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn the_acting_players_location_reads_and_writes_through_their_turn() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let player = add_guest(game, lp);
                set_last_death(game, 0, Some(("minecraft:overworld".into(), [4, 70, -9])));
                // During the guest's turn the acting player resolves, and the record is the one swapped into the level.
                let seen = game
                    .as_player(lp, 1, |game, lp| {
                        let before = player.last_death_location(
                            &sunrise_gameplay::game::server_side::ServerAtRef {
                                g: &*game,
                                lp: &*lp,
                            },
                        );
                        let set = player.set_last_death_location(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            Some(at([1, 2, 3])),
                        );
                        (
                            before,
                            set,
                            player.last_death_location(
                                &sunrise_gameplay::game::server_side::ServerAtRef {
                                    g: &*game,
                                    lp: &*lp,
                                },
                            ),
                        )
                    })
                    .unwrap();
                assert_eq!(seen, (Some(at([4, 70, -9])), true, Some(at([1, 2, 3]))));
                assert_eq!(
                    last_death(game, 0),
                    &Some(("minecraft:overworld".into(), [1, 2, 3]))
                );
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn the_death_location_survives_a_playerdata_save_and_load() {
        use sunrise_sim::lan::playerdata;

        with_game(|game| {
            game.with_turn(|game, lp| {
                let player = add_guest(game, lp);
                assert!(player.set_last_death_location(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(at([4, 70, -9]))
                ));

                let world = std::env::temp_dir().join(format!(
                    "sunrise-death-location-{}-{:?}",
                    std::process::id(),
                    std::time::SystemTime::now()
                ));
                std::fs::create_dir_all(&world).unwrap();
                let saved = &game.server.lan.as_ref().unwrap().hub.guests[0];
                let (saved_record, saved_attachments) = game
                    .server
                    .players
                    .record_and_attachments(saved.player)
                    .unwrap();
                playerdata::save(
                    saved,
                    saved_record.view(),
                    saved_record.body_view(),
                    saved_record.progress_view(saved_attachments),
                    saved_record.mode_view(),
                    &world,
                    &Default::default(),
                );

                // A fresh record of the same player never died until it loads.
                let mut fresh = new_guest(2, 123);
                let mut fresh_record =
                    sunrise_gameplay::game::server_side::PlayerRecord::for_guest();
                assert_eq!(fresh_record.server.data.last_death, None);
                let mut fresh_attachments =
                    sunrise_mod_runtime::attachments::ResidentAttachments::default();
                let (fresh_parts, mut fresh_body, mut fresh_progress, fresh_mode) =
                    fresh_record.all(&mut fresh_attachments);
                assert!(playerdata::load(
                    &mut fresh,
                    fresh_parts,
                    &mut fresh_body,
                    &mut fresh_progress,
                    fresh_mode,
                    &world
                ));
                assert_eq!(
                    fresh_record.server.data.last_death,
                    Some(("minecraft:overworld".into(), [4, 70, -9]))
                );

                // Put in place of the saved one, it reads through the handle.
                fresh.player = sunrise_sim::lan::PlayerSlab::allocate(
                    &mut game.server.players,
                    sunrise_sim::lan::ActorIdentity {
                        conn: fresh.conn,
                        uuid: fresh.uuid,
                        entity_id: fresh.entity_id,
                        fake: fresh.is_fake(),
                        name: fresh.name.as_str().into(),
                    },
                )
                .unwrap();
                game.server
                    .players
                    .get_mut(fresh.player)
                    .unwrap()
                    .server
                    .data
                    .last_death = fresh_record.server.data.last_death.take();
                game.server.lan.as_mut().unwrap().hub.guests.replace(
                    0,
                    fresh,
                    &mut game.server.players,
                );
                assert_eq!(
                    player.last_death_location(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(at([4, 70, -9]))
                );
                std::fs::remove_dir_all(&world).unwrap();
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn edits_to_the_dead_players_record_follow_the_respawn_copy_policy() {
        use mod_api::{Hand, PlayerDataRefusal};
        use sunrise_gameplay_common::game::{
            SideGame as _, native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _,
            native_give_stack::NativeGiveStackGameExt1 as _,
            native_server::NativeServerGameExt1 as _,
        };

        // The game fixture publishes engine registries. Run it in its own process.
        const CHILD: &str = "SUNRISE_RESIDENT_PLAYER_SETTERS_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--include-ignored",
                    "--exact",
                    "cut_layout::game::native_player_death::tests::edits_to_the_dead_players_record_follow_the_respawn_copy_policy",
                ])
                .env(CHILD, "1")
                .status()
                .unwrap();
            assert!(result.success());
            return;
        }
        super::super::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                let player = game.player(lp, 13).unwrap();
                let other = game.player(lp, 12).unwrap();
                let pearl = "minecraft:ender_pearl";
                let rock = game
                    .item_from_snbt(r#"{id:"minecraft:stone",count:3}"#)
                    .unwrap();
                let saved = Some(at([4, 72, -3]));
                for (mode, selected, copied_count) in [(0, 0, None), (3, 5, Some(3))] {
                    let key = game
                        .server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .update_guest(13, |guest| guest.player)
                        .unwrap();
                    game.server
                        .players
                        .get_mut(key)
                        .unwrap()
                        .mode_parts()
                        .set_mode(sunrise_core::game_mode::GameMode::from_id(mode).unwrap());
                    let mut body = game.server.players.get_mut(key).unwrap().body_parts();
                    body.body.set_health(0.0);
                    body.death.dead = true;
                    assert!(game.player_set_item_cooldown(lp, player, pearl, 18));
                    let me = player.body(&game.at_ref(lp)).unwrap().entity();
                    let living = game.living(lp, me).unwrap();
                    assert_eq!(
                        living.alive(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: &*game,
                            lp: &*lp
                        }),
                        Some(false)
                    );
                    assert!(
                        living
                            .set_hand_item(
                                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                                Hand::Off,
                                Some(rock.clone())
                            )
                            .unwrap()
                    );
                    game.as_player(lp, 13, |game, lp| {
                        assert!(player.set_selected_slot(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            5
                        ));
                        assert_eq!(
                            game.player_item_cooldowns(lp, player).unwrap()[0].ticks_left,
                            18
                        );
                        assert!(game.player_remove_item_cooldown(lp, player, pearl));
                        assert_eq!(
                            game.player_has_item_cooldown(lp, player, pearl),
                            Some(false)
                        );
                        assert_eq!(
                            player.set_inventory_slot(
                                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                                5,
                                Some(rock.clone())
                            ),
                            Ok(())
                        );
                        assert_eq!(
                            player.set_ender_chest_slot(
                                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                                8,
                                Some(rock.clone())
                            ),
                            Ok(())
                        );
                        assert!(player.set_last_death_location(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            saved.clone()
                        ));
                        game.as_player(lp, 12, |game, lp| {
                            assert!(!player.set_last_death_location(
                                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                                None
                            ));
                            assert_eq!(
                                player.set_inventory_slot(
                                    &mut sunrise_gameplay::game::server_side::ServerAt {
                                        g: game,
                                        lp
                                    },
                                    5,
                                    None
                                ),
                                Err(PlayerDataRefusal::Stale)
                            );
                            assert_eq!(
                                other.last_death_location(
                                    &sunrise_gameplay::game::server_side::ServerAtRef {
                                        g: &*game,
                                        lp: &*lp
                                    }
                                ),
                                None
                            );
                        })
                        .unwrap();
                    })
                    .unwrap();
                    let slots = |view: mod_api::InventoryView<'_>| {
                        [5, 40].map(|slot| view.get(slot).map(|stack| stack.count()))
                    };
                    assert_eq!(
                        player.with_inventory(
                            &sunrise_gameplay::game::server_side::ServerAtRef {
                                g: &*game,
                                lp: &*lp
                            },
                            slots
                        ),
                        Some([Some(3); 2])
                    );
                    assert_eq!(
                        player.respawn(&mut sunrise_gameplay::game::server_side::ServerAt {
                            g: game,
                            lp
                        }),
                        Ok(())
                    );
                    assert_eq!(
                        player.selected_slot(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: &*game,
                            lp: &*lp
                        }),
                        Some(selected)
                    );
                    assert_eq!(
                        player.with_inventory(
                            &sunrise_gameplay::game::server_side::ServerAtRef {
                                g: &*game,
                                lp: &*lp
                            },
                            slots
                        ),
                        Some([copied_count; 2])
                    );
                    assert_eq!(
                        player.with_ender_chest(
                            &sunrise_gameplay::game::server_side::ServerAtRef {
                                g: &*game,
                                lp: &*lp
                            },
                            |view| view.get(8).map(|stack| stack.count())
                        ),
                        Some(Some(3))
                    );
                    assert_eq!(
                        player.last_death_location(
                            &sunrise_gameplay::game::server_side::ServerAtRef {
                                g: &*game,
                                lp: &*lp
                            }
                        ),
                        saved
                    );
                }
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_death_records_the_floored_block_and_dimension() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let player = add_guest(game, lp);
                {
                    // Dying in the Nether at a fractional position.
                    let key = game
                        .server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(0, |guest| {
                            guest.dimension = "minecraft:the_nether".into();
                            guest.player
                        });
                    let mut body = game.server.players.get_mut(key).unwrap().body_parts();
                    body.body.set_position([-1.2, 64.9, 7.1]);
                    body.body.set_health(0.0);
                }
                game.guest_die(lp, 0, 1);

                let guest = &game.server.lan.as_ref().unwrap().hub.guests[0];
                assert!(
                    game.server
                        .players
                        .get(guest.player)
                        .unwrap()
                        .body_view()
                        .death
                        .dead
                );
                assert_eq!(
                    last_death(game, 0),
                    &Some(("minecraft:the_nether".into(), [-2, 64, 7]))
                );
                // The Nether is not open here; the location still reads.
                assert_eq!(
                    player.last_death_location(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(GlobalPos::new(
                        Identifier::parse("minecraft:the_nether").unwrap(),
                        BlockPos::new(-2, 64, 7)
                    ))
                );
                assert!(player.set_last_death_location(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(at([1, 2, 3]))
                ));
                assert_eq!(
                    player.last_death_location(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    Some(at([1, 2, 3]))
                );
                game.as_player(lp, 1, |game, lp| {
                    assert!(lp.common.pl.player.as_ref().unwrap().health.dead_or_dying());
                    assert!(player.set_last_death_location(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        None
                    ));
                })
                .unwrap();
                assert_eq!(
                    player.last_death_location(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    None
                );
            });
        });
    }
}
