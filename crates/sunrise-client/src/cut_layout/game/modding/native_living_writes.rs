#![cfg(test)]
#[cfg(test)]
pub(crate) mod tests {

    use super::super::native_entity_refs::tests::{with_game, with_resident_game};
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    use sunrise_gameplay_common::game::native_living_body::NativeLivingBodyGameExt3;

    use super::super::native_living_flags::tests::{guest, guest_server, packets, sync_guests};

    use super::super::native_living_position::tests::floor_and_zombies;

    use sunrise_sim::mobs::stuck::StuckTimers;

    use mod_api::Hand;

    use mod_api::{EntityId, EntityRef, Identifier, Incarnation, WorldEpoch};

    use sunrise_core::geometry::Vec3;

    use sunrise_items::items::ItemStack;

    use sunrise_sim::lan::waypoints::Icon;

    use sunrise_sim::mobs::Mob;

    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
    };

    fn entity_key(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<EntityKey> {
        lp.common
            .lv
            .store
            .by_id(EntityId::new(id)?)
            .and_then(|occupant| occupant.entity_key())
    }

    fn mob_mut(lp: &mut sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> &mut Mob {
        let key = entity_key(lp, id).unwrap();
        lp.common.lv.bodies.mobs.get_mut(key).unwrap()
    }

    #[test]
    #[ignore = "daily"]
    fn a_mob_swings_while_its_hand_and_loot_flags_live_on_the_mob_handle() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                for (id, kind) in [(12, "minecraft:zombie"), (13, "minecraft:cow")] {
                    let kind = game.res.mob_types().get(kind).unwrap().clone();
                    let mob = Mob::new(kind, 0.0);
                    let base = EntityBase::new(
                        EntityId::new(id).unwrap(),
                        mob.kind.type_key,
                        [0, 0, 0, id as i32],
                        Vec3::ZERO,
                        DEFAULT_MAX_AIR,
                    );
                    game.admit_new_mob(lp, base, ColdBase::new(), mob);
                }
                let zombie = game.living(lp, game.entity(lp, 12).unwrap()).unwrap();

                assert!(game.living_swing(lp, zombie, Hand::Off, false));
                assert!(mob_mut(lp, 12).ai.swinging);
                assert_eq!(mob_mut(lp, 12).extra.swing_right_arm, Some(false));
                // In the first half of a swing it doesn't restart, past it does.
                mob_mut(lp, 12).ai.swing_time = 1;
                assert!(!game.living_swing(lp, zombie, Hand::Main, false));
                mob_mut(lp, 12).ai.swing_time = 3;
                assert!(game.living_swing(lp, zombie, Hand::Main, false));
                assert_eq!(mob_mut(lp, 12).ai.swing_time, -1);

                // A mob keeps what is stuck in it, but no spin and, using nothing,
                // no item use timer.
                assert_eq!(game.living_arrow_count(lp, zombie), Some(0));
                assert!(game.living_set_arrow_count(lp, zombie, 3));
                assert!(game.living_set_stinger_count(lp, zombie, 2));
                assert!(game.living_set_arrow_removal_ticks(lp, zombie, 4));
                assert!(game.living_set_stinger_removal_ticks(lp, zombie, 5));
                let counts = sunrise_sim::mobs::mob_synced_ref(
                    &lp.common.lv.store,
                    entity_key(lp, 12).unwrap(),
                )
                .unwrap();
                assert_eq!((counts.arrows(), counts.stingers()), (3, 2));
                assert_eq!(
                    mob_mut(lp, 12).extra.stuck,
                    StuckTimers {
                        remove_arrow_time: 4,
                        remove_stinger_time: 5,
                    }
                );
                assert_eq!(game.living_arrow_count(lp, zombie), Some(3));
                assert_eq!(game.living_stinger_count(lp, zombie), Some(2));
                assert_eq!(game.living_item_use_remaining(lp, zombie), Some(0));
                assert!(!game.living_set_item_use_remaining(lp, zombie, 3));
                assert!(!game.living_set_riptiding(lp, zombie, 20, 8.0, None));

                let stale = EntityRef::new(
                    WorldEpoch::new(zombie.entity().epoch().get() + 1),
                    EntityId::new(12).unwrap(),
                    Incarnation::ENTITY,
                );
                let stale = mod_api::LivingRef::new(stale);
                assert!(!game.living_swing(lp, stale, Hand::Main, true));
                assert_eq!(game.living_arrow_count(lp, stale), None);
                assert!(!game.living_set_stinger_count(lp, stale, 1));
                assert_eq!(game.living_item_use_remaining(lp, stale), None);
                assert!(!game.living_set_item_use_remaining(lp, stale, 1));
                assert!(!game.living_set_riptiding(lp, stale, 20, 8.0, None));
                let style = Identifier::parse("example:flag").unwrap();
                assert!(!game.living_set_waypoint_style(lp, stale, &style));
                assert!(!game.living_set_waypoint_color(lp, stale, Some(0xFF)));
            });
        });
    }
    /// What is stuck in a mob falls out in the mob's own ticks, one in a count's
    /// worth of `20 * (30 - count)` ticks as for a player, the timer a write set
    /// running first.
    #[test]
    #[ignore = "daily"]
    fn a_mobs_stuck_arrows_and_stingers_fall_out_in_its_ticks() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                floor_and_zombies(game, lp);
                let zombie = game.living(lp, game.entity(lp, 12).unwrap()).unwrap();
                assert!(game.living_set_arrow_count(lp, zombie, 3));
                assert!(game.living_set_arrow_removal_ticks(lp, zombie, 2));
                assert!(game.living_set_stinger_count(lp, zombie, 1));
                assert!(game.living_set_stinger_removal_ticks(lp, zombie, 1));
                game.tick_mobs(lp).unwrap();
                // The stinger's last tick ran, the arrow's has one more.
                assert_eq!(game.living_stinger_count(lp, zombie), Some(0));
                assert_eq!(game.living_arrow_count(lp, zombie), Some(3));
                game.tick_mobs(lp).unwrap();
                assert_eq!(game.living_arrow_count(lp, zombie), Some(2));
                // The next one waits `20 * (30 - 2)` ticks from the new count.
                assert_eq!(mob_mut(lp, 12).extra.stuck.remove_arrow_time, 0);
                game.tick_mobs(lp).unwrap();
                assert_eq!(
                    mob_mut(lp, 12).extra.stuck.remove_arrow_time,
                    20 * (30 - 2) - 1
                );
                // The other zombie has none of it.
                assert_eq!(mob_mut(lp, 13).extra.stuck, StuckTimers::default());
                let other = sunrise_sim::mobs::mob_synced_ref(
                    &lp.common.lv.store,
                    entity_key(lp, 13).unwrap(),
                )
                .unwrap();
                assert_eq!((other.arrows(), other.stingers()), (0, 0));
            });
        });
    }
    /// A spear's use counts its own ticks, which a write to the ticks left
    /// moves: the next tick goes on from there.
    #[test]
    #[ignore = "daily"]
    fn a_mobs_spear_use_goes_on_from_the_ticks_a_write_left() {
        use sunrise_items::equipment::MAINHAND;
        with_game(|game| {
            game.with_turn(|game, lp| {
                floor_and_zombies(game, lp);
                let zombie = game.living(lp, game.entity(lp, 12).unwrap()).unwrap();
                let spear = ItemStack::new("minecraft:iron_spear", 1);
                mob_mut(lp, 12).extra.set_slot_stack(MAINHAND, Some(spear));
                mob_mut(lp, 12).ai.targets.clear();
                mob_mut(lp, 12).ai.goals.clear();
                assert!(game.living_start_using_item(lp, zombie, Hand::Main));
                let own = game.living_item_use_remaining(lp, zombie).unwrap();
                assert!(own > 10);
                assert!(game.living_set_item_use_remaining(lp, zombie, own - 10));
                assert_eq!(mob_mut(lp, 12).extra.using_item, 11);
                game.tick_mobs(lp).unwrap();
                assert_eq!(mob_mut(lp, 12).extra.using_item, 12);
                assert_eq!(game.living_item_use_remaining(lp, zombie), Some(own - 11));
            });
        });
    }
    /// A waypoint write is `/waypoint modify`: what it stores is what the command
    /// stores, for the entities the command takes.
    #[test]
    #[ignore = "daily"]
    fn a_waypoint_write_on_a_mob_is_kept_with_the_waypoint() {
        use sunrise_gameplay_common::game::commands_common::Target;
        with_game(|game| {
            game.with_turn(|game, lp| {
                floor_and_zombies(game, lp);
                let zombie = game.living(lp, game.entity(lp, 12).unwrap()).unwrap();
                let style = Identifier::parse("example:flag").unwrap();
                assert!(game.living_set_waypoint_style(lp, zombie, &style));
                // The bits above the colour are dropped.
                assert!(game.living_set_waypoint_color(lp, zombie, Some(0xAB12_34CD)));
                let icon = game.waypoint_icon(lp, Target::Mob(12));
                assert_eq!(icon.style.as_str(), "example:flag");
                assert_eq!(icon.color, Some(0x12_34CD));
                // The other zombie keeps the default icon, and a colour of none
                // gives the colour back.
                assert_eq!(game.waypoint_icon(lp, Target::Mob(13)), Icon::default());
                assert!(game.living_set_waypoint_color(lp, zombie, None));
                let icon = game.waypoint_icon(lp, Target::Mob(12));
                assert_eq!((icon.style.as_str(), icon.color), ("example:flag", None));
            });
        });
    }
    /// A guest's waypoint is told again to the players who see it, with the new
    /// style and colour, and a spin shows in the flags the players around get,
    /// counts down in the guest's ticks and ends when asked to.
    #[test]
    #[ignore = "daily"]
    fn a_guests_waypoint_and_riptide_writes_reach_the_players_around() {
        use sunrise_protocol::{
            entity_data::Value,
            packets::play::{Clientbound as C, waypoint_operation},
        };
        with_game(|game| {
            game.with_turn(|game, lp| {
                guest_server(game, lp, false, true);
                let (spinner, _rx) = guest(game, lp, 12);
                let (_, observer) = guest(game, lp, 13);
                let host = game.server.lan.as_mut().unwrap();
                for conn in [12, 13] {
                    host.hub.update_guest(conn, |g| g.ticks = 5).unwrap();
                }
                for conn in [12, 13] {
                    game.lan_register_player_waypoint(lp, conn);
                }
                let waypoints = |sent: &[C]| -> Vec<(i32, String, Option<i32>)> {
                    sent.iter()
                        .filter_map(|p| match p {
                            C::TrackedWaypoint(w) => {
                                Some((w.operation, w.style.to_string(), w.color))
                            }
                            _ => None,
                        })
                        .collect()
                };

                game.lan_update_waypoints(lp);
                assert_eq!(
                    waypoints(&packets(&observer)),
                    [(waypoint_operation::TRACK, "minecraft:default".into(), None)]
                );
                let style = Identifier::parse("example:flag").unwrap();
                assert!(game.living_set_waypoint_style(lp, spinner, &style));
                assert!(game.living_set_waypoint_color(lp, spinner, Some(0x12_34AB)));
                game.lan_update_waypoints(lp);
                assert_eq!(
                    waypoints(&packets(&observer)),
                    [
                        (
                            waypoint_operation::UNTRACK,
                            "minecraft:default".into(),
                            None
                        ),
                        (
                            waypoint_operation::TRACK,
                            "example:flag".into(),
                            // The packet carries the colour as ARGB, opaque.
                            Some(0xFF12_34AB_u32 as i32)
                        ),
                    ]
                );

                let spin_flag = |sent: &[C]| -> Option<bool> {
                    sent.iter().rev().find_map(|p| match p {
                        C::SetEntityData(p) if p.id == 12 => {
                            p.values.iter().find_map(|v| match v {
                                (8, _, Value::Byte(flags)) => Some(flags & 4 != 0),
                                _ => None,
                            })
                        }
                        _ => None,
                    })
                };
                assert!(!game.living_set_riptiding(lp, spinner, 20, f32::INFINITY, None));
                // The stack that started the spin is recorded, as a trident's release records its own
                // (#7325).
                let rod = sunrise_items::items::ItemStack::new("minecraft:fishing_rod", 1);
                assert!(game.living_set_riptiding(lp, spinner, 20, 8.0, Some(&rod)));
                game.lan_living_flags();
                sync_guests(game, lp);
                assert_eq!(spin_flag(&packets(&observer)), Some(true));
                game.tick_guests(lp);
                game.as_player(lp, 12, |_game, lp| {
                    let player = lp.common.pl.player.as_ref().unwrap();
                    assert_eq!(player.auto_spin_attack_ticks, 19);
                    assert_eq!(player.auto_spin_attack_dmg, 8.0);
                    assert_eq!(
                        player.auto_spin_attack_item.as_ref().map(|s| &*s.item),
                        Some("minecraft:fishing_rod")
                    );
                })
                .unwrap();
                // Ended by a write: the damage and the stack go with it, and the flag.
                assert!(game.living_set_riptiding(lp, spinner, 0, 8.0, Some(&rod)));
                game.lan_living_flags();
                sync_guests(game, lp);
                assert_eq!(spin_flag(&packets(&observer)), Some(false));
                game.as_player(lp, 12, |_game, lp| {
                    let player = lp.common.pl.player.as_ref().unwrap();
                    assert_eq!(player.auto_spin_attack_ticks, 0);
                    assert_eq!(player.auto_spin_attack_dmg, 0.0);
                    assert!(player.auto_spin_attack_item.is_none());
                })
                .unwrap();
                // A spin started without a stack records none.
                assert!(game.living_set_riptiding(lp, spinner, 20, 8.0, None));
                game.as_player(lp, 12, |_game, lp| {
                    assert!(
                        lp.common
                            .pl
                            .player
                            .as_ref()
                            .unwrap()
                            .auto_spin_attack_item
                            .is_none()
                    );
                })
                .unwrap();
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn a_player_keeps_its_stuck_arrows_and_item_use_timer() {
        use std::sync::{
            Arc,
            atomic::{AtomicI32, AtomicUsize},
        };
        use sunrise_gameplay::game::server_side::lan::LanSettings;
        use sunrise_protocol::packets::configuration::ClientInformation;
        use sunrise_sim::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
        with_game(|game| {
            game.with_turn(|game, lp| {
                let settings = LanSettings {
                    port: 0,
                    guest_commands: false,
                    force_game_mode: false,
                };
                let net = NetConfig {
                    listen: false,
                    announce: false,
                    lod_distance: 0,
                    ..NetConfig::lan(0, String::new(), 2)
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
                    max_players: 2,
                    integrated: true,
                    levels: game.server.level_shapes.clone(),
                    level_seeds: game.server.levels.0.runtime.seeds(),
                };
                game.lan_host(lp, settings, net, config).unwrap();
                let (tx, _rx) = std::sync::mpsc::channel();
                let player = sunrise_sim::lan::PlayerSlab::allocate(
                    &mut game.server.players,
                    sunrise_sim::lan::ActorIdentity {
                        conn: 12,
                        uuid: 12,
                        entity_id: 12,
                        fake: false,
                        name: "guest12".into(),
                    },
                )
                .unwrap();
                game.server
                    .players
                    .get_mut(player)
                    .unwrap()
                    .body_parts()
                    .seed([3.0, 64.0, 5.0]);
                let mut guest = Guest::new(
                    player,
                    Joined {
                        conn: 12,
                        uuid: 12,
                        name: "guest12".into(),
                        properties: Vec::new(),
                        info: ClientInformation::new(8),
                        brand: String::new(),
                        sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                        latency: Arc::new(AtomicI32::new(0)),
                        address: "127.0.0.1:1".parse().unwrap(),
                        expected: false,
                    },
                    12,
                    [3.0, 64.0, 5.0],
                    10,
                );
                guest.placed = true;
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .push(guest, &mut game.server.players);

                // A first turn starts a fresh combat record: take it first.
                game.as_player(lp, 12, |_, _lp| {}).unwrap();
                let player = game.living(lp, game.entity(lp, 12).unwrap()).unwrap();

                // Between its turns the guest's counts are in its combat record.
                assert_eq!(game.living_arrow_count(lp, player), Some(0));
                assert!(game.living_set_arrow_count(lp, player, 4));
                assert!(game.living_set_stinger_count(lp, player, 2));
                assert!(game.living_set_arrow_removal_ticks(lp, player, 7));
                assert!(game.living_set_stinger_removal_ticks(lp, player, 9));
                let stuck = &game
                    .server
                    .players
                    .by_conn(game.server.lan.as_ref().unwrap(), 12)
                    .unwrap()
                    .server
                    .combat
                    .0
                    .record()
                    .unwrap()
                    .stuck;
                assert_eq!((stuck.arrows, stuck.stingers), (4, 2));
                assert_eq!((stuck.remove_arrow_time, stuck.remove_stinger_time), (7, 9));
                assert_eq!(game.living_arrow_count(lp, player), Some(4));
                assert_eq!(game.living_stinger_count(lp, player), Some(2));
                assert!(game.living_swing(lp, player, Hand::Off, false));
                // No item in use: nothing to move.
                assert_eq!(game.living_item_use_remaining(lp, player), Some(0));
                assert!(!game.living_set_item_use_remaining(lp, player, 5));

                // Between its turns its use is in its own record too: a bow's is 72000.
                assert_eq!(game.living_used_item_hand(lp, player), None);
                game.as_player(lp, 12, |_game, lp| {
                    lp.common.pl.offhand = Some(ItemStack::new("minecraft:bow", 1));
                })
                .unwrap();
                assert!(game.living_start_using_item(lp, player, Hand::Off));
                assert_eq!(game.living_used_item_hand(lp, player), Some(Hand::Off));
                assert_eq!(game.living_item_use_remaining(lp, player), Some(72_000));
                assert!(game.living_release_using_item(lp, player));
                assert_eq!(game.living_used_item_hand(lp, player), None);
                assert!(!game.living_release_using_item(lp, player));

                // The acting player's own state: an item in use for 3 of 32 ticks.
                game.as_player(lp, 12, |game, lp| {
                    let player = game.living(lp, game.entity(lp, 12).unwrap()).unwrap();
                    assert_eq!(game.living_arrow_count(lp, player), Some(4));
                    lp.common.pl.using = Some((0, 3));
                    lp.common.pl.use_duration = 32;
                    assert_eq!(game.living_item_use_remaining(lp, player), Some(29));
                    assert!(game.living_set_item_use_remaining(lp, player, 1));
                    assert_eq!(lp.common.pl.use_duration, 4);
                    assert_eq!(game.living_item_use_remaining(lp, player), Some(1));
                    lp.common.pl.using = None;
                    // Its swing is queued for it when asked: not in the first half.
                    lp.common.pl.swing.ticks = 0;
                    lp.pl.out.packets.clear();
                    assert!(game.living_swing(lp, player, Hand::Main, true));
                    assert_eq!(lp.pl.out.packets.len(), 1);
                    lp.common.pl.swing.ticks = 1;
                    assert!(!game.living_swing(lp, player, Hand::Main, true));
                    assert_eq!(lp.pl.out.packets.len(), 1);
                })
                .unwrap();
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn a_mobs_swing_reaches_clients_with_the_hand_asked_for() {
        use std::sync::{
            Arc,
            atomic::{AtomicI32, AtomicUsize},
        };
        use sunrise_gameplay::game::server_side::lan::LanSettings;
        use sunrise_protocol::packets::{configuration::ClientInformation, play::Clientbound};
        use sunrise_sim::lan::{
            Joined, NetConfig, Out, PlayerSender, guest::Guest, hub::HubConfig,
        };
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let settings = LanSettings {
                    port: 0,
                    guest_commands: false,
                    force_game_mode: false,
                };
                let net = NetConfig {
                    listen: false,
                    announce: false,
                    lod_distance: 0,
                    ..NetConfig::lan(0, String::new(), 2)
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
                    max_players: 2,
                    integrated: true,
                    levels: game.server.level_shapes.clone(),
                    level_seeds: game.server.levels.0.runtime.seeds(),
                };
                game.lan_host(lp, settings, net, config).unwrap();
                let (tx, rx) = std::sync::mpsc::channel();
                let player = sunrise_sim::lan::PlayerSlab::allocate(
                    &mut game.server.players,
                    sunrise_sim::lan::ActorIdentity {
                        conn: 12,
                        uuid: 12,
                        entity_id: 12,
                        fake: false,
                        name: "guest12".into(),
                    },
                )
                .unwrap();
                game.server
                    .players
                    .get_mut(player)
                    .unwrap()
                    .body_parts()
                    .seed([3.0, 64.0, 5.0]);
                let mut guest = Guest::new(
                    player,
                    Joined {
                        conn: 12,
                        uuid: 12,
                        name: "guest12".into(),
                        properties: Vec::new(),
                        info: ClientInformation::new(8),
                        brand: String::new(),
                        sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                        latency: Arc::new(AtomicI32::new(0)),
                        address: "127.0.0.1:1".parse().unwrap(),
                        expected: false,
                    },
                    12,
                    [3.0, 64.0, 5.0],
                    10,
                );
                guest.placed = true;
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .push(guest, &mut game.server.players);
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let mob = Mob::new(kind, 0.0);
                let base = EntityBase::new(
                    EntityId::new(40).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, 40],
                    Vec3::new(3.0, 64.0, 5.0),
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, base, ColdBase::new(), mob);
                let zombie = game.living(lp, game.entity(lp, 40).unwrap()).unwrap();

                // The hand in the swing packet the flush sends after each swing.
                let mut sent = Vec::new();
                for natural in [false, true] {
                    for hand in [Hand::Off, Hand::Main] {
                        mob_mut(lp, 40).ai.swinging = false;
                        mob_mut(lp, 40).ai.swing_time = 0;
                        if natural {
                            // A swing no hand was named for (a melee attack).
                            mob_mut(lp, 40).swing();
                        } else {
                            assert!(game.living_swing(lp, zombie, hand, false));
                        }
                        game.lan_flush_effects(lp);
                        while let Ok(Out::Packet(body)) = rx.try_recv() {
                            let mut reader = sunrise_protocol::buf::Reader::new(&body);
                            let id = reader.varint().unwrap();
                            if let Ok(Clientbound::SwingAnimation(p)) =
                                Clientbound::decode(id, reader.rest())
                            {
                                sent.push(p.hand);
                            }
                        }

                        // The swing runs on, so the next one is a new start.
                        mob_mut(lp, 40).ai.swing_time = 3;
                        game.lan_flush_effects(lp);
                        if natural {
                            break;
                        }
                    }
                }
                assert_eq!(sent, [1, 0, 0]);
            });
        });
    }
}
