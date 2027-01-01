use crate::game::native_entity_refs::tests::with_game_role_client;
use crate::prepared_test_root::prepared_root;
use sunrise_gameplay_common::game::execution_role::ExecutionRole;
use sunrise_items::items::ItemStack;
use sunrise_protocol::packets::play::{
    self, AttributeModifier, AttributeSnapshot, Clientbound as C,
};

fn spawn(dimension: &str) -> play::SpawnInfo {
    play::SpawnInfo {
        dimension_type: 0,
        dimension: dimension.into(),
        seed: 1,
        game_type: 0,
        previous_game_type: None,
        debug: false,
        flat: false,
        last_death: None,
        portal_cooldown: 0,
        sea_level: 63,
    }
}

fn login() -> C {
    C::Login(play::Login {
        player_id: 7,
        hardcore: false,
        levels: vec!["minecraft:overworld".into()],
        max_players: 20,
        chunk_radius: 8,
        simulation_distance: 8,
        reduced_debug_info: false,
        show_death_screen: true,
        limited_crafting: false,
        spawn: spawn("minecraft:overworld"),
        online_mode: false,
        enforces_secure_chat: false,
    })
}

fn position(teleport: i32) -> C {
    C::PlayerPosition(play::PlayerPosition {
        teleport,
        position: [0.5, 65.0, 0.5],
        delta: [0.0; 3],
        yaw: 0.0,
        pitch: 0.0,
        relatives: 0,
    })
}

/// #13541: a portal's respawn keeps the modifiers (`assignAllValues`), a death's only the bases.
#[test]
#[ignore = "daily"]
fn a_new_player_after_a_portal_keeps_the_old_ones_modifiers() {
    with_game_role_client(prepared_root(&[]), ExecutionRole::Client, |game| {
        game.with_here(|game, lp| {
            let (pipe, _server) = sunrise_protocol::connection::Pipe::pair();
            game.connect_local(lp, pipe, "Steve").unwrap();
            game.handle_packet(lp, login()).unwrap();
            game.handle_packet(lp, position(1)).unwrap();
            // A diamond chestplate (8 defence, 2 toughness) and a datapack modifier.
            let armor = game.motion.attributes().id("minecraft:armor").unwrap();
            let toughness = game
                .motion
                .attributes()
                .id("minecraft:armor_toughness")
                .unwrap();
            let modifier = |id: &str, amount| AttributeModifier {
                id: id.into(),
                amount,
                operation: 0,
            };
            game.handle_packet(
                lp,
                C::UpdateAttributes(play::UpdateAttributes {
                    id: 7,
                    values: vec![
                        AttributeSnapshot {
                            attribute: armor.registry_id(),
                            base: 0.0,
                            modifiers: vec![
                                modifier("minecraft:armor.chestplate", 8.0),
                                modifier("test:bonus", 3.0),
                            ],
                        },
                        AttributeSnapshot {
                            attribute: toughness.registry_id(),
                            base: 0.0,
                            modifiers: vec![modifier("minecraft:armor.chestplate", 2.0)],
                        },
                    ],
                }),
            )
            .unwrap();
            let read = |lp: &mut sunrise_client_gameplay::game::ClientTurn, name: &str| {
                lp.common
                    .pl
                    .player
                    .as_mut()
                    .unwrap()
                    .attribute(name)
                    .unwrap()
            };
            assert_eq!(read(lp, "minecraft:armor"), 11.0);
            assert_eq!(read(lp, "minecraft:armor_toughness"), 2.0);
            // Through the portal: the Respawn keeps all data, the position makes the player.
            game.handle_packet(
                lp,
                C::Respawn(play::Respawn {
                    spawn: spawn("minecraft:the_end"),
                    keep: 3,
                }),
            )
            .unwrap();
            assert!(lp.common.pl.player.is_none());
            game.handle_packet(lp, position(2)).unwrap();
            assert_eq!(read(lp, "minecraft:armor"), 11.0);
            assert_eq!(read(lp, "minecraft:armor_toughness"), 2.0);
            // Then a Nether portal, the server's attributes arriving before the position: the new
            // player holds them as vanilla's already does.
            game.handle_packet(
                lp,
                C::Respawn(play::Respawn {
                    spawn: spawn("minecraft:the_nether"),
                    keep: 3,
                }),
            )
            .unwrap();
            game.handle_packet(
                lp,
                C::UpdateAttributes(play::UpdateAttributes {
                    id: 7,
                    values: vec![AttributeSnapshot {
                        attribute: armor.registry_id(),
                        base: 0.0,
                        modifiers: vec![modifier("minecraft:armor.chestplate", 8.0)],
                    }],
                }),
            )
            .unwrap();
            game.handle_packet(lp, position(3)).unwrap();
            assert_eq!(read(lp, "minecraft:armor"), 8.0);
            assert_eq!(read(lp, "minecraft:armor_toughness"), 2.0);
            // A death's Respawn keeps no modifiers: base values only.
            game.handle_packet(
                lp,
                C::Respawn(play::Respawn {
                    spawn: spawn("minecraft:overworld"),
                    keep: 0,
                }),
            )
            .unwrap();
            game.handle_packet(lp, position(4)).unwrap();
            assert_eq!(read(lp, "minecraft:armor"), 0.0);
            assert_eq!(read(lp, "minecraft:armor_toughness"), 0.0);
        });
    });
}

/// A second respawn drops the modifiers the first one kept, queued updates included.
#[test]
#[ignore = "daily"]
fn a_second_respawn_before_the_position_drops_the_modifiers_it_does_not_keep() {
    with_game_role_client(prepared_root(&[]), ExecutionRole::Client, |game| {
        game.with_here(|game, lp| {
            let (pipe, _server) = sunrise_protocol::connection::Pipe::pair();
            game.connect_local(lp, pipe, "Steve").unwrap();
            game.handle_packet(lp, login()).unwrap();
            game.handle_packet(lp, position(1)).unwrap();
            let armor = game.motion.attributes().id("minecraft:armor").unwrap();
            let update = |game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
                          lp: &mut sunrise_client_gameplay::game::ClientTurn,
                          base: f64,
                          modifiers: Vec<AttributeModifier>| {
                game.handle_packet(
                    lp,
                    C::UpdateAttributes(play::UpdateAttributes {
                        id: 7,
                        values: vec![AttributeSnapshot {
                            attribute: armor.registry_id(),
                            base,
                            modifiers,
                        }],
                    }),
                )
                .unwrap();
            };
            let modifier = |id: &str, amount| AttributeModifier {
                id: id.into(),
                amount,
                operation: 0,
            };
            let read = |lp: &mut sunrise_client_gameplay::game::ClientTurn| {
                lp.common
                    .pl
                    .player
                    .as_mut()
                    .unwrap()
                    .attribute("minecraft:armor")
                    .unwrap()
            };
            // A non-default base (5) and a modifier the old player wears (3).
            update(game, lp, 5.0, vec![modifier("test:pre", 3.0)]);
            assert_eq!(read(lp), 8.0);
            // An update queued between the two respawns still carries the old modifier.
            game.handle_packet(
                lp,
                C::Respawn(play::Respawn {
                    spawn: spawn("minecraft:the_end"),
                    keep: 3,
                }),
            )
            .unwrap();
            update(game, lp, 5.0, vec![modifier("test:pre", 3.0)]);
            game.handle_packet(
                lp,
                C::Respawn(play::Respawn {
                    spawn: spawn("minecraft:overworld"),
                    keep: 0,
                }),
            )
            .unwrap();
            game.handle_packet(lp, position(2)).unwrap();
            assert_eq!(read(lp), 5.0);
            update(game, lp, 5.0, vec![modifier("test:post", 2.0)]);
            assert_eq!(read(lp), 7.0);
        });
    });
}

/// A respawn that drops the modifiers stays base-only when a later respawn keeps them.
#[test]
#[ignore = "daily"]
fn a_modifier_dropped_by_a_respawn_does_not_come_back_with_a_later_keep() {
    with_game_role_client(prepared_root(&[]), ExecutionRole::Client, |game| {
        game.with_here(|game, lp| {
            let (pipe, _server) = sunrise_protocol::connection::Pipe::pair();
            game.connect_local(lp, pipe, "Steve").unwrap();
            game.handle_packet(lp, login()).unwrap();
            game.handle_packet(lp, position(1)).unwrap();
            let armor = game.motion.attributes().id("minecraft:armor").unwrap();
            let armor_update = AttributeSnapshot {
                attribute: armor.registry_id(),
                base: 5.0,
                modifiers: vec![AttributeModifier {
                    id: "test:pre".into(),
                    amount: 3.0,
                    operation: 0,
                }],
            };
            game.handle_packet(
                lp,
                C::UpdateAttributes(play::UpdateAttributes {
                    id: 7,
                    values: vec![armor_update],
                }),
            )
            .unwrap();
            let read = |lp: &mut sunrise_client_gameplay::game::ClientTurn| {
                lp.common
                    .pl
                    .player
                    .as_mut()
                    .unwrap()
                    .attribute("minecraft:armor")
                    .unwrap()
            };
            assert_eq!(read(lp), 8.0);
            game.handle_packet(
                lp,
                C::Respawn(play::Respawn {
                    spawn: spawn("minecraft:overworld"),
                    keep: 0,
                }),
            )
            .unwrap();
            game.handle_packet(
                lp,
                C::Respawn(play::Respawn {
                    spawn: spawn("minecraft:the_end"),
                    keep: 3,
                }),
            )
            .unwrap();
            game.handle_packet(lp, position(2)).unwrap();
            assert_eq!(read(lp), 5.0);
        });
    });
}

/// A session replaced while a respawn waits for its position takes no attributes of that respawn.
#[test]
#[ignore = "daily"]
fn a_replaced_session_does_not_take_a_pending_respawns_attributes() {
    with_game_role_client(prepared_root(&[]), ExecutionRole::Client, |game| {
        game.with_here(|game, lp| {
            let (pipe, _server) = sunrise_protocol::connection::Pipe::pair();
            game.connect_local(lp, pipe, "Steve").unwrap();
            game.handle_packet(lp, login()).unwrap();
            game.handle_packet(lp, position(1)).unwrap();
            let armor = game.motion.attributes().id("minecraft:armor").unwrap();
            game.handle_packet(
                lp,
                C::UpdateAttributes(play::UpdateAttributes {
                    id: 7,
                    values: vec![AttributeSnapshot {
                        attribute: armor.registry_id(),
                        base: 5.0,
                        modifiers: vec![AttributeModifier {
                            id: "test:pre".into(),
                            amount: 3.0,
                            operation: 0,
                        }],
                    }],
                }),
            )
            .unwrap();
            game.handle_packet(
                lp,
                C::Respawn(play::Respawn {
                    spawn: spawn("minecraft:the_end"),
                    keep: 3,
                }),
            )
            .unwrap();
            game.init_remote_for_replay(lp).unwrap();
            game.handle_packet(lp, position(2)).unwrap();
            let player = lp.common.pl.player.as_mut().unwrap();
            assert_eq!(player.attribute("minecraft:armor").unwrap(), 0.0);
        });
    });
}

/// After a login, attributes sent before the position hold; a held sword leaves the sent speed.
#[test]
#[ignore = "daily"]
fn attributes_sent_before_the_first_position_after_a_login_hold() {
    with_game_role_client(prepared_root(&[]), ExecutionRole::Client, |game| {
        game.with_here(|game, lp| {
            let (pipe, _server) = sunrise_protocol::connection::Pipe::pair();
            game.connect_local(lp, pipe, "Steve").unwrap();
            game.handle_packet(lp, login()).unwrap();
            let attack_speed = game
                .motion
                .attributes()
                .id("minecraft:attack_speed")
                .unwrap();
            game.handle_packet(
                lp,
                C::UpdateAttributes(play::UpdateAttributes {
                    id: 7,
                    values: vec![AttributeSnapshot {
                        attribute: attack_speed.registry_id(),
                        base: 1024.0,
                        modifiers: Vec::new(),
                    }],
                }),
            )
            .unwrap();
            game.handle_packet(lp, position(1)).unwrap();
            assert_eq!(game.main_hand_attack_speed(lp), 1024.0);
            let selected = lp.common.pl.selected;
            lp.common.pl.inventory[selected] = Some(ItemStack::new("minecraft:diamond_sword", 1));
            game.apply_equipment(lp);
            assert_eq!(game.main_hand_attack_speed(lp), 1024.0);
        });
    });
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;
