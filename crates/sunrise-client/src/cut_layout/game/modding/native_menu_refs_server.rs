#![cfg(test)]
#[cfg(feature = "client")]
use mod_api::EntityRef;
#[cfg(feature = "client")]
use mod_api::MenuSlotBacking;
#[cfg(feature = "client")]
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
#[cfg(feature = "client")]
use sunrise_items::items::ItemStack;

#[cfg(feature = "client")]
use sunrise_gameplay_common::game::native_menu_refs_common::NativeMenuRefsCommonGameExt1 as _;

#[cfg(feature = "client")]
use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;

#[cfg(test)]
pub(crate) mod tests {
    #[cfg(feature = "client")]
    use super::*;
    #[cfg(feature = "client")]
    use sunrise_client_gameplay::game::client_side::native_menu_refs::tests::guest;
    #[cfg(feature = "client")]
    use sunrise_gameplay_common::game::api_values::TryIntoApi;
    #[cfg(feature = "client")]
    use sunrise_sim::lan::menu::VEHICLE_KEY_Y;
    #[cfg(feature = "client")]
    use sunrise_sim::lan::{NetConfig, hub::HubConfig};

    #[cfg(feature = "client")]
    fn player_key(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        conn: u32,
        uuid: u128,
    ) -> sunrise_sim::lan::PlayerKey {
        let identity = sunrise_sim::lan::ActorIdentity {
            conn,
            uuid,
            entity_id: conn as i32,
            fake: false,
            name: "guest".into(),
        };
        sunrise_sim::lan::PlayerSlab::allocate(&mut game.server.players, identity).unwrap()
    }
    #[cfg(feature = "client")]
    use {
        crate::game::server_side::native_entity_refs::tests::with_game,
        sunrise_gameplay::game::server_side::lan::LanSettings,
    };

    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn a_server_closes_a_guests_menu_and_sets_their_selected_slot() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let config = HubConfig {
                    default_game_mode: 0,
                    guest_commands: false,
                    force_game_mode: false,
                    hardcore: false,
                    view_distance: 4,
                    simulation_distance: 4,
                    allow_flight: true,
                    seed: 0,
                    max_players: 10,
                    integrated: true,
                    levels: game.server.level_shapes.clone(),
                    level_seeds: game.server.levels.0.runtime.seeds(),
                };
                let mut net = NetConfig::lan(0, "test".into(), 10);
                net.listen = false;
                game.lan_host(
                    lp,
                    LanSettings {
                        port: 0,
                        guest_commands: false,
                        force_game_mode: false,
                    },
                    net,
                    config,
                )
                .unwrap();
                let key = player_key(game, 1, 123);
                let mut g = guest();
                g.player = key;
                let server = &mut game.server;
                server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .push(g, &mut server.players);
                let player = game.player(lp, 123).unwrap();

                // The selected slot: a slot past the hotbar is refused, a real one is held.
                assert_eq!(
                    player.selected_slot(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(0)
                );
                assert!(!player.set_selected_slot(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    9
                ));
                assert!(player.set_selected_slot(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    4
                ));
                assert!(
                    player.set_selected_slot(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        4
                    ),
                    "the same slot is no error"
                );
                assert_eq!(
                    player.selected_slot(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(4)
                );
                assert_eq!(game.server.players.get(key).unwrap().common.selected, 4);

                // A menu: closing it returns the carried stack and leaves no menu behind.
                let stone = ItemStack::new("minecraft:stone", 4);
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .open_native_menu(
                        1,
                        1,
                        sunrise_core::nbt::Tag::String("test".into()),
                        vec![Some(stone.clone())],
                        &mut game.server.players,
                    )
                    .unwrap();
                game.server.players.get_mut(key).unwrap().common.carried = Some(stone.clone());
                let menu = game.player_container_menu(lp, player).unwrap();
                assert_ne!(
                    menu.container_id(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(0)
                );
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .update(0, |guest| guest.disconnect_pending = true);
                assert!(
                    !menu.close_container(&mut sunrise_gameplay::game::server_side::ServerAt {
                        g: game,
                        lp
                    }),
                    "disconnect owns the teardown"
                );
                assert_eq!(game.player_container_menu(lp, player), Some(menu));
                let hub = &mut game.server.lan.as_mut().unwrap().hub;
                assert_eq!(
                    game.server
                        .players
                        .get(key)
                        .unwrap()
                        .common
                        .carried
                        .as_ref(),
                    Some(&stone)
                );
                hub.guests
                    .update(0, |guest| guest.disconnect_pending = false);
                game.as_player(lp, 1, |game, lp| {
                    assert_eq!(
                        player.container_menu(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some(menu)
                    );
                    assert!(menu.close_container(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                    ));
                    assert!(
                        !menu.close_container(&mut sunrise_gameplay::game::server_side::ServerAt {
                            g: game,
                            lp
                        }),
                        "the generation retired in the turn"
                    );
                    assert!(
                        lp.common.pl.carried.is_none(),
                        "close returned the live cursor"
                    );
                    assert_eq!(
                        lp.common
                            .pl
                            .inventory
                            .iter()
                            .flatten()
                            .map(|s| s.count)
                            .sum::<u32>(),
                        4
                    );
                })
                .unwrap();
                let guest = &game.server.lan.as_ref().unwrap().hub.guests[0];
                assert!(guest.menu.is_none(), "the menu is gone");
                let record = game.server.players.get(key).unwrap();
                assert!(
                    record.common.carried.is_none(),
                    "the cursor stack went back"
                );
                assert_eq!(
                    record
                        .common
                        .inventory
                        .iter()
                        .flatten()
                        .map(|s| s.count)
                        .sum::<u32>(),
                    4,
                    "to the inventory, none lost or doubled"
                );
                assert!(
                    !menu.close_container(&mut sunrise_gameplay::game::server_side::ServerAt {
                        g: game,
                        lp
                    }),
                    "a stale menu is refused"
                );
                // The player's own inventory menu is never closed.
                let inventory = game.player_container_menu(lp, player).unwrap();
                assert_eq!(
                    inventory.container_id(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(0)
                );
                assert!(!inventory.close_container(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                ));
            });
        });
    }

    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn menus_read_storage_and_invalidate_on_replacement_wrap_and_reconnect() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let config = HubConfig {
                    default_game_mode: 0,
                    guest_commands: false,
                    force_game_mode: false,
                    hardcore: false,
                    view_distance: 4,
                    simulation_distance: 4,
                    allow_flight: true,
                    seed: 0,
                    max_players: 10,
                    integrated: true,
                    levels: game.server.level_shapes.clone(),
                    level_seeds: game.server.levels.0.runtime.seeds(),
                };
                let mut net = NetConfig::lan(0, "test".into(), 10);
                net.listen = false;
                game.lan_host(
                    lp,
                    LanSettings {
                        port: 0,
                        guest_commands: false,
                        force_game_mode: false,
                    },
                    net,
                    config,
                )
                .unwrap();
                let key = player_key(game, 1, 123);
                let mut g = guest();
                g.player = key;
                let server = &mut game.server;
                server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .push(g, &mut server.players);
                let player = game.player(lp, 123).unwrap();
                let inventory = game.player_container_menu(lp, player).unwrap();
                assert_eq!(
                    inventory.container_id(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(0)
                );
                assert_eq!(
                    inventory.kind(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(None)
                );
                assert_eq!(
                    inventory.slot_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(46)
                );
                assert_eq!(
                    inventory.slot(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        0
                    ),
                    Some(None)
                );
                assert_eq!(
                    game.menu_slot_backing(lp, inventory, 36),
                    Some(MenuSlotBacking::Player(0))
                );
                assert_eq!(
                    game.menu_slot_backing(lp, inventory, 45),
                    Some(MenuSlotBacking::Player(40))
                );
                assert_eq!(
                    inventory.slot(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        46
                    ),
                    None
                );
                let stone = ItemStack::new("minecraft:stone", 4);
                {
                    let record = game.server.players.get_mut(key).unwrap();
                    record.common.inventory[9] = Some(stone.clone());
                    record.common.carried = Some(stone.clone());
                }
                let title = sunrise_core::nbt::Tag::String("test".into());
                let window = game
                    .server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .open_native_menu(
                        1,
                        1,
                        title.clone(),
                        vec![Some(stone.clone())],
                        &mut game.server.players,
                    )
                    .unwrap();
                assert_eq!(
                    inventory.slot_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                let menu = game.player_container_menu(lp, player).unwrap();
                assert_eq!(
                    menu.container_id(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(window)
                );
                assert_eq!(
                    menu.kind(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(Some("minecraft:generic_9x1".into()))
                );
                assert_eq!(
                    menu.slot_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(45)
                );
                assert_eq!(
                    menu.slot(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        0
                    ),
                    Some(Some(stone.try_into_api().unwrap()))
                );
                assert_eq!(
                    menu.slot(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        1
                    ),
                    Some(None)
                );
                assert_eq!(
                    menu.slot(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        9
                    ),
                    Some(Some(stone.try_into_api().unwrap()))
                );
                // Like a new AbstractContainerMenu, this window starts with an empty cursor,
                // independent of the inventory menu's carried stack.
                assert_eq!(
                    menu.carried(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(None)
                );
                let stick = ItemStack::new("minecraft:stick", 2);
                game.server.players.get_mut(key).unwrap().common.carried = Some(stick.clone());
                assert_eq!(
                    menu.carried(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(Some(stick.try_into_api().unwrap()))
                );
                assert_eq!(
                    game.menu_slot_backing(lp, menu, 0),
                    Some(MenuSlotBacking::Native(0))
                );
                assert_eq!(
                    game.menu_slot_backing(lp, menu, 9),
                    Some(MenuSlotBacking::Player(9))
                );
                assert_eq!(
                    game.menu_slot_backing(lp, menu, 36),
                    Some(MenuSlotBacking::Player(0))
                );
                assert_eq!(game.menu_slot_backing(lp, menu, 45), None);
                let host = game.server.lan.as_mut().unwrap();
                for _ in 0..100 {
                    host.hub
                        .open_native_menu(1, 1, title.clone(), vec![], &mut game.server.players)
                        .unwrap();
                }
                assert_eq!(host.hub.guests[0].menu.as_ref().unwrap().window, window);
                assert_eq!(
                    menu.slot_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                let newer = game.player_container_menu(lp, player).unwrap();
                let host = game.server.lan.as_mut().unwrap();
                host.hub.close_container(1, &mut game.server.players);
                assert_eq!(
                    newer.slot_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                let inventory = game.player_container_menu(lp, player).unwrap();
                assert_eq!(
                    inventory.carried(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(Some(stone.try_into_api().unwrap()))
                );
                *game.guest_menus_mut(lp, 1).unwrap().crafting.table = Some((
                    7,
                    0,
                    Box::new(sunrise_sim::menu::Menu::new(
                        sunrise_sim::menu::Kind::Crafting,
                    )),
                    [0; 3],
                ));
                assert_eq!(game.player_container_menu(lp, player), None);
                assert_eq!(
                    inventory.slot_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                let old = game.server.lan.as_ref().unwrap().hub.guests[0].player;
                let key = player_key(game, 1, 123);
                let mut g = guest();
                g.player = key;
                let host = game.server.lan.as_mut().unwrap();
                host.hub.guests.replace(0, g, &mut game.server.players);
                assert!(game.server.players.retire(old).is_ok());
                assert_eq!(
                    inventory.slot_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );

                use sunrise_level::containers::BlockEntity;
                use sunrise_sim::lan::menu::Slots;
                let a = (1, 2, 3);
                let b = (2, 2, 3);
                let stone = ItemStack::new("minecraft:stone", 3);
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert(a, BlockEntity::Chest(vec![None; 2]));
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert(b, BlockEntity::Chest(vec![Some(stone.clone()); 3]));
                game.server.lan.as_mut().unwrap().hub.open_container(
                    &lp.common.lv.world,
                    1,
                    "minecraft:generic_9x1",
                    title.clone(),
                    a,
                    Slots::Double(a, b),
                    vec![None; 5],
                    None,
                    &mut game.server.players,
                );
                let menu = game.player_container_menu(lp, player).unwrap();
                assert_eq!(
                    game.menu_slot_backing(lp, menu, 2),
                    Some(MenuSlotBacking::BlockEntity {
                        level: game.level(lp, "minecraft:overworld").unwrap(),
                        pos: [b.0, b.1, b.2],
                        slot: 0
                    })
                );
                assert_eq!(
                    menu.slot(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        2
                    ),
                    Some(Some(stone.try_into_api().unwrap()))
                );
                let vehicle = (i32::MAX - 15, VEHICLE_KEY_Y, 42);
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert(vehicle, BlockEntity::Chest(vec![Some(stone.clone())]));
                game.server.lan.as_mut().unwrap().hub.open_container(
                    &lp.common.lv.world,
                    1,
                    "minecraft:generic_9x1",
                    title,
                    vehicle,
                    Slots::Block(vehicle),
                    vec![None],
                    None,
                    &mut game.server.players,
                );
                let menu = game.player_container_menu(lp, player).unwrap();
                assert_eq!(
                    game.menu_slot_backing(lp, menu, 0),
                    Some(MenuSlotBacking::Entity {
                        entity: EntityRef::new(
                            game.level(lp, "minecraft:overworld").unwrap().epoch(),
                            mod_api::EntityId::new(42).unwrap(),
                            mod_api::Incarnation::ENTITY,
                        ),
                        slot: 0
                    })
                );
                assert_eq!(
                    menu.slot(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        0
                    ),
                    Some(Some(stone.try_into_api().unwrap()))
                );

                // Identical coordinates in different dimensions must not alias.
                let gold = ItemStack::new("minecraft:gold_ingot", 2);
                let emerald = ItemStack::new("minecraft:emerald", 3);
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert(a, BlockEntity::Chest(vec![Some(gold.clone())]));
                let title = sunrise_core::nbt::Tag::String("dimension".into());
                game.server.lan.as_mut().unwrap().hub.open_container(
                    &lp.common.lv.world,
                    1,
                    "minecraft:generic_9x1",
                    title.clone(),
                    a,
                    Slots::Block(a),
                    vec![Some(gold.clone())],
                    None,
                    &mut game.server.players,
                );
                let overworld_menu = game.player_container_menu(lp, player).unwrap();
                let overworld = game.level(lp, "minecraft:overworld").unwrap();
                assert!(
                    (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Nether
                        && !game.common.options.execution_role.is_client())
                    .then_some(lp.common.lv.dim())
                    .filter(|_| game
                        .set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                        .is_ok())
                    .is_some()
                );
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert(a, BlockEntity::Chest(vec![Some(emerald.clone())]));
                let key = player_key(game, 2, 456);
                let mut nether_guest = guest();
                nether_guest.player = key;
                nether_guest.conn = 2;
                nether_guest.uuid = 456;
                nether_guest.entity_id = 2;
                nether_guest.dimension = "minecraft:the_nether".into();
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .push(nether_guest, &mut game.server.players);
                game.server.lan.as_mut().unwrap().hub.open_container(
                    &lp.common.lv.world,
                    2,
                    "minecraft:generic_9x1",
                    title,
                    a,
                    Slots::Block(a),
                    vec![Some(emerald.clone())],
                    None,
                    &mut game.server.players,
                );
                let other_player = game.player(lp, 456).unwrap();
                let nether_menu = game.player_container_menu(lp, other_player).unwrap();
                let nether = game.level(lp, "minecraft:the_nether").unwrap();
                assert_eq!(
                    overworld_menu.slot(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        0
                    ),
                    Some(Some(gold.try_into_api().unwrap()))
                );
                assert_eq!(
                    game.menu_slot_backing(lp, overworld_menu, 0),
                    Some(MenuSlotBacking::BlockEntity {
                        level: overworld,
                        pos: [a.0, a.1, a.2],
                        slot: 0
                    })
                );
                assert!(
                    (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Overworld
                        && !game.common.options.execution_role.is_client())
                    .then_some(lp.common.lv.dim())
                    .filter(|_| game
                        .set_root_dim(lp, sunrise_gameplay_common::game::Dim::Overworld)
                        .is_ok())
                    .is_some()
                );
                assert_eq!(
                    nether_menu.slot(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        0
                    ),
                    Some(Some(emerald.try_into_api().unwrap()))
                );
                assert_eq!(
                    game.menu_slot_backing(lp, nether_menu, 0),
                    Some(MenuSlotBacking::BlockEntity {
                        level: nether,
                        pos: [a.0, a.1, a.2],
                        slot: 0
                    })
                );
            });
        });
    }
}
