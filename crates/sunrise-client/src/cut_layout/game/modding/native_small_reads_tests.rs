//! A client's `LevelRef::brightness`, `EntityRef::set_sprinting` and the server's
//! `tick_rate_is_frozen`.

use super::native_entity_refs::tests::with_game;
use mod_api::LightLayer;
use sunrise_gameplay::game::native_guest_turn_tests::with_guests;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_gameplay_common::game::execution_role::ExecutionRole;
use sunrise_gameplay_common::game::native_entity_state_common::NativeEntityStateCommonGameExt1;

/// A client reads the light of the level it shows, only while logged in.
#[test]
#[ignore = "daily"]
fn a_client_reads_the_light_of_its_level() {
    use std::sync::Arc;
    use sunrise_level::chunk::{Chunk, Light};
    use sunrise_protocol::connection::Pipe;
    super::native_entity_refs::tests::with_client_game(|game| {
        game.with_here(|game, lp| {
            let (client, _server) = Pipe::pair();
            game.connect_local(lp, client, "BrightnessTest").unwrap();
            game.client.remote.as_mut().unwrap().logged_in = true;
            let mut chunk = Chunk::empty(0, 0);
            Arc::make_mut(&mut chunk.sections[0]).light = Light::Uniform(0xC5);
            lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
            let level = game.level(lp, "minecraft:overworld").unwrap();
            let lit = [3, -60, 5];
            assert_eq!(
                game.level_brightness(lp, level, LightLayer::Block, lit),
                Some(5)
            );
            assert_eq!(
                game.level_brightness(lp, level, LightLayer::Sky, lit),
                Some(12)
            );
            assert_eq!(
                game.level_brightness(lp, level, LightLayer::Sky, [16, -60, 0]),
                None
            );
            assert_eq!(
                level.can_see_sky(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    lit
                ),
                Some(false)
            );
            game.client.remote.as_mut().unwrap().logged_in = false;
            assert_eq!(
                game.level_brightness(lp, level, LightLayer::Block, lit),
                None
            );
        });
    });
}

/// A client's restricted level and handle read its local support and light without loading chunks.
#[test]
#[ignore = "daily"]
fn restricted_level_support_and_sky_reads() {
    use super::native_entity_refs::tests::with_client_game;
    use mod_api::{BlockFace, LevelHost, SupportType};
    use std::sync::Arc;
    use sunrise_level::chunk::{Chunk, Light};
    use sunrise_protocol::connection::Pipe;
    mod_platform::testing::with_mods(Default::default(), || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (client, _server) = Pipe::pair();
                game.connect_local(lp, client, "SupportReadTest").unwrap();
                game.client.remote.as_mut().unwrap().logged_in = true;
                let pos = [3, -60, 5];
                let unloaded = [32, -60, 5];
                // Beyond the top light padding of the Overworld, not a block position.
                let above = [3, lp.common.lv.world.shape.max_y() + 16, 5];
                let mut chunk = Chunk::empty(0, 0);
                Arc::make_mut(&mut chunk.sections[0]).light = Light::Uniform(0xF0);
                lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                lp.common
                    .lv
                    .world
                    .set(pos[0], pos[1], pos[2], stone)
                    .unwrap();
                let level = game.native_client_level().unwrap();
                assert_eq!(
                    level.block_face_sturdy(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        pos,
                        BlockFace::Up,
                        SupportType::Full
                    ),
                    Some(true)
                );
                assert_eq!(
                    level.can_see_sky(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        pos
                    ),
                    Some(true)
                );
                assert_eq!(
                    level.can_see_sky(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        above
                    ),
                    Some(true)
                );
                assert_eq!(
                    level.can_see_sky(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        unloaded
                    ),
                    Some(true)
                );
                game.with_level(lp, |_, level, _| {
                    for support in [SupportType::Full, SupportType::Center, SupportType::Rigid] {
                        assert_eq!(
                            level.block_face_sturdy(pos, BlockFace::Up, support),
                            Some(true)
                        );
                        assert_eq!(
                            level.block_face_sturdy([4, -60, 5], BlockFace::Up, support),
                            Some(false)
                        );
                        assert_eq!(
                            level.block_face_sturdy(unloaded, BlockFace::Up, support),
                            None
                        );
                    }
                    assert_eq!(
                        level.block_face_sturdy(above, BlockFace::Up, SupportType::Full),
                        None
                    );
                    assert_eq!(level.can_see_sky(pos), Some(true));
                    assert_eq!(level.can_see_sky(unloaded), Some(true));
                    assert_eq!(level.can_see_sky(above), Some(true));
                });
                // A dimension type with the same range but no sky layer cannot see the sky.
                lp.common.lv.world.shape.sky_light = false;
                assert_eq!(
                    level.can_see_sky(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        above
                    ),
                    Some(false)
                );
                game.with_level(lp, |_, level, _| {
                    assert_eq!(level.can_see_sky(above), Some(false))
                });
                assert!(!lp.common.lv.world.loaded(unloaded[0], unloaded[2]));
                // A view without a live client level still refuses, even with a column in memory.
                game.client.remote.as_mut().unwrap().logged_in = false;
                assert_eq!(
                    level.can_see_sky(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        pos
                    ),
                    None
                );
                assert_eq!(
                    level.block_face_sturdy(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        pos,
                        BlockFace::Up,
                        SupportType::Rigid
                    ),
                    None
                );
                game.with_level(lp, |_, level, _| {
                    assert_eq!(
                        level.block_face_sturdy(pos, BlockFace::Up, SupportType::Rigid),
                        None
                    );
                    assert_eq!(level.can_see_sky(pos), None);
                });
            });
        });
    });
}

/// `EntityRef::is_sitting` answers each mob's own test (`Fox.isSitting`, `Panda.isSitting`,
/// `Camel.isCamelSitting`, `TamableAnimal.isInSittingPose`), and none for a kind without one or
/// a stale handle.
#[test]
#[ignore = "daily"]
fn is_sitting_reads_each_mobs_own_test() {
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::ServerGame;
    use sunrise_level::chunk::Chunk;
    use sunrise_sim::mobs::{Mob, fox, panda};
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
    };
    with_game(|game| {
        game.with_turn(|game, lp| {
            let kinds = [
                "minecraft:wolf",
                "minecraft:fox",
                "minecraft:panda",
                "minecraft:camel",
                "minecraft:cow",
            ];
            let mut keys = Vec::new();
            for (i, kind) in kinds.iter().enumerate() {
                let kind = game.res.mob_types().get(*kind).unwrap().clone();
                let mob = Mob::new(kind, 0.0);
                let id = 40 + i as u32;
                let base = EntityBase::new(
                    mod_api::EntityId::new(id).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, id as i32],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                keys.push(game.admit_new_mob(lp, base, ColdBase::new(), mob));
            }
            game.server.next_entity = game.server.next_entity.max(44);
            // An entity is found only in a loaded column.
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
            let read = |game: &ServerGame<'_>,
                        lp: &sunrise_gameplay::game::server_side::ServerTurn,
                        id: u32| {
                game.entity_is_sitting(lp, game.entity(lp, id).unwrap())
            };
            for id in 40..44 {
                assert_eq!(read(game, lp, id), Some(false), "mob {id} stands");
            }
            assert_eq!(read(game, lp, 44), None, "a cow has no sitting test");
            fn mob(
                lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                key: EntityKey,
            ) -> &mut Mob {
                lp.common.lv.bodies.mobs.get_mut(key).unwrap()
            }
            mob(lp, keys[0]).extra.sitting_pose = true;
            mob(lp, keys[1]).extra.ints[0] = fox::SITTING;
            let base = lp.common.lv.store.base(keys[2]).unwrap();
            let panda_mob = lp.common.lv.bodies.mobs.get_mut(keys[2]).unwrap();
            panda::set_flags(panda_mob, base, panda::FLAG_SIT);
            mob(lp, keys[3]).extra.camel_sitting = true;
            for id in 40..44 {
                assert_eq!(read(game, lp, id), Some(true), "mob {id} sits");
            }
            // A fox's other flags are not sitting.
            mob(lp, keys[1]).extra.ints[0] = fox::CROUCHING;
            assert_eq!(read(game, lp, 41), Some(false));
            let entity = game.entity(lp, 40).unwrap();
            let stale = mod_api::EntityRef::new(
                mod_api::WorldEpoch::new(entity.epoch().get() + 1),
                entity.id(),
                mod_api::Incarnation::ENTITY,
            );
            assert_eq!(game.entity_is_sitting(lp, stale), None);
        });
    });
}

/// A guest's sprinting is written to its row, so it survives the turn boundary the body is
/// rebuilt at, and its speed modifier stays with the flag; a stale handle sets nothing.
#[test]
#[ignore = "daily"]
fn a_guests_sprinting_survives_a_turn() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let host = sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp };
            let entity = game.player(lp, 13).unwrap().body(&host).unwrap().entity();
            // A guest has no body until its first turn.
            assert!(game.as_player(lp, 13, |_, _| ()).is_some());
            assert_eq!(game.entity_is_sprinting(lp, entity), Some(false));
            let stored = |game: &sunrise_gameplay::game::ServerGame<'_>| {
                let key = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(13)
                    .unwrap()
                    .player;
                let body = game.server.players.get(key).unwrap().body_view();
                let modifier = body.body.motion().unwrap().has_sprint_modifier();
                (body.body.sprinting(), modifier)
            };
            assert!(game.entity_set_sprinting(lp, entity, true));
            assert_eq!(stored(game), (true, true));
            assert_eq!(game.entity_is_sprinting(lp, entity), Some(true));
            // The next turn starts from the row, and ends with the row still set.
            let mut in_turn = None;
            game.as_player(lp, 13, |game, lp| {
                in_turn = Some(game.entity_is_sprinting(lp, entity));
            });
            assert_eq!(in_turn, Some(Some(true)));
            assert_eq!(stored(game), (true, true));
            // Inside a turn the write goes to the row as well.
            game.as_player(lp, 13, |game, lp| {
                assert!(game.entity_set_sprinting(lp, entity, false))
            });
            assert_eq!(stored(game), (false, false));
            let stale = mod_api::EntityRef::new(
                mod_api::WorldEpoch::new(entity.epoch().get() + 1),
                entity.id(),
                mod_api::Incarnation::ENTITY,
            );
            assert!(!game.entity_set_sprinting(lp, stale, true));
        });
    });
}

/// `EntityRef::armor_stand_pose` and `armor_stand_flags` read the stand's pose rotations and
/// client flags on a server and on a client; none for another kind or a stale handle.
#[test]
#[ignore = "daily"]
fn armor_stand_pose_and_flags_read_the_stand() {
    use super::native_entity_refs::tests::with_client_game;
    use sunrise_core::geometry::Vec3;
    use sunrise_sim::entities::ArmorStand;
    use sunrise_sim::mobs::Mob;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
    };
    fn check<'g, G: NativeEntityStateCommonGameExt1<'g>>(
        game: &mut G,
        lp: &mut sunrise_gameplay_common::game::Turn<
            <G as sunrise_gameplay_common::game::SideGame<'g>>::TurnSide,
        >,
        key: EntityKey,
    ) {
        // An entity is found only in a loaded column.
        lp.common.lv.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
        );
        let stand = lp.common.lv.bodies.armor_stands.get_mut(key).unwrap();
        stand.pose = [
            [1.0, 2.0, 3.0],
            [4.0, 5.0, 6.0],
            [-10.0, 0.0, -10.0],
            [-15.0, 0.0, 10.0],
            [-1.0, 0.0, -1.0],
            [1.0, 0.0, 1.0],
        ];
        stand.small = true;
        stand.show_arms = true;
        stand.no_base_plate = true;
        let entity = game.entity(lp, 21).expect("the stand's handle");
        assert_eq!(
            game.entity_armor_stand_pose(lp, entity),
            Some(mod_api::ArmorStandPose {
                head: [1.0, 2.0, 3.0],
                body: [4.0, 5.0, 6.0],
                left_arm: [-10.0, 0.0, -10.0],
                right_arm: [-15.0, 0.0, 10.0],
                left_leg: [-1.0, 0.0, -1.0],
                right_leg: [1.0, 0.0, 1.0],
            })
        );
        assert_eq!(
            game.entity_armor_stand_flags(lp, entity),
            Some(mod_api::ArmorStandFlags {
                small: true,
                show_arms: true,
                show_base_plate: false,
                marker: false,
            })
        );
        let stale = mod_api::EntityRef::new(
            mod_api::WorldEpoch::new(entity.epoch().get() + 1),
            entity.id(),
            mod_api::Incarnation::ENTITY,
        );
        assert_eq!(game.entity_armor_stand_pose(lp, stale), None);
        assert_eq!(game.entity_armor_stand_flags(lp, stale), None);
    }
    with_game(|game| {
        game.with_turn(|game, lp| {
            game.server.next_entity = game.server.next_entity.max(21);
            let at = Vec3::new(0.5, 64.0, 0.5);
            let base = EntityBase::new(
                mod_api::EntityId::new(21).unwrap(),
                mod_api::__private::resolved_entity_type_key("minecraft:armor_stand").unwrap(),
                [0, 0, 0, 21],
                at,
                DEFAULT_MAX_AIR,
            );
            let stand =
                game.admit_new_armor_stand(lp, base, ColdBase::new(), ArmorStand::new(at, 0.0));
            check(game, lp, stand);
            // Another kind has neither.
            let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            let base = EntityBase::new(
                mod_api::EntityId::new(22).unwrap(),
                cow.type_key,
                [0, 0, 0, 22],
                Vec3::ZERO,
                DEFAULT_MAX_AIR,
            );
            game.admit_new_mob(lp, base, ColdBase::new(), Mob::new(cow, 0.0));
            game.server.next_entity = game.server.next_entity.max(22);
            let cow = game.entity(lp, 22).unwrap();
            assert_eq!(game.entity_armor_stand_pose(lp, cow), None);
            assert_eq!(game.entity_armor_stand_flags(lp, cow), None);
        });
    });
    with_client_game(|game| {
        game.with_here(|game, lp| {
            use sunrise_protocol::packets::play::{self, Clientbound as C};
            let _server =
            sunrise_client_gameplay::game::client_side::native_client_session::tests::logged_client(
                game, lp,
            );
            let kind = game
                .client
                .remote
                .as_ref()
                .unwrap()
                .builtin
                .get("minecraft:entity_type")
                .unwrap()
                .id("minecraft:armor_stand")
                .unwrap();
            game.handle_packet(
                lp,
                C::AddEntity(play::AddEntity {
                    id: 21,
                    uuid: 21,
                    kind,
                    position: [0.5, 64.0, 0.5],
                    velocity: [0.0; 3],
                    pitch: 0,
                    yaw: 0,
                    head_yaw: 0,
                    data: 0,
                }),
            )
            .unwrap();
            let stand = game.client.replicas.key_by_wire_i32(21).unwrap();
            check(game, lp, stand);
        });
    });
}

/// The server's frozen state follows `/tick freeze`; a client has none.
#[test]
#[ignore = "daily"]
fn the_tick_rate_is_frozen_on_a_server_only() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.clock.set_frozen(true);
        assert_eq!(game.tick_rate_is_frozen(), Some(true));
        game.clock.set_frozen(false);
        assert_eq!(game.tick_rate_is_frozen(), Some(false));
        game.options.execution_role = ExecutionRole::Client;
        game.options.dedicated = None;
        assert_eq!(game.tick_rate_is_frozen(), None);
    });
}

/// Menu reads follow the local client's prediction and reject every other player.
#[test]
#[ignore = "daily"]
fn a_client_reads_only_its_own_menu() {
    mod_platform::testing::with_mods(Vec::<mod_api::ModEntry>::new().into(), || {
        super::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                game.connect_local(lp, client, "MenuReadTest").unwrap();
                game.client.remote.as_mut().unwrap().logged_in = true;
                let player = game.local_player().unwrap();
                let other =
                    mod_api::__private::game::player_ref(player.epoch(), player.record(), 42);
                assert_eq!(game.player_container_menu(lp, other), None);
                let stack = sunrise_items::items::ItemStack::new("minecraft:stone", 7);
                lp.common.pl.inventory[0] = Some(stack.clone());
                lp.common.pl.carried = Some(stack.clone());
                let inventory = game.player_container_menu(lp, player).unwrap();
                assert_eq!(game.menu_slot_count(lp, inventory), Some(46));
                assert_eq!(game.menu_slot(lp, inventory, 36), Some(Some(stack.clone())));
                assert_eq!(game.menu_carried(lp, inventory), Some(Some(stack.clone())));
                game.client
                    .remote
                    .as_mut()
                    .unwrap()
                    .menu
                    .set(Some((1, "minecraft:generic_9x3".into())));
                let open = game.player_container_menu(lp, player).unwrap();
                assert_eq!(game.menu_slot_count(lp, open), Some(63));
                assert_eq!(game.menu_slot(lp, open, 54), Some(Some(stack)));
                assert_eq!(game.menu_slot_count(lp, inventory), None);
                game.client.remote.as_mut().unwrap().menu.set(None);
                assert_eq!(game.menu_slot_count(lp, open), None);
                assert_eq!(
                    game.menu_slot_count(lp, game.player_container_menu(lp, player).unwrap()),
                    Some(46)
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn client_merchant_offers_follow_the_open_menu() {
    use super::native_entity_refs::tests::with_client_game;
    use mod_api::__private::game::Fields;
    use mod_api::ClientHost;
    use sunrise_client_gameplay::game::client_side::native_client_session::tests::logged_client;
    use sunrise_core::nbt::Tag;
    use sunrise_game_data::text::Text;
    use sunrise_protocol::{
        item::{Component, Stack, component::STORED_ENCHANTMENTS},
        packets::{
            configuration::{RegistryData, RegistryEntry},
            play,
        },
        registry::Builtin,
    };
    mod_platform::testing::with_mods(Default::default(), || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let _server = logged_client(game, lp);
                let remote = game.client.remote.as_mut().unwrap();
                remote.builtin = std::sync::Arc::new(
                    Builtin::parse(
                        r#"{
                "minecraft:item":{"entries":{
                    "minecraft:emerald":{"protocol_id":1},
                    "minecraft:book":{"protocol_id":2},
                    "minecraft:enchanted_book":{"protocol_id":3}
                }},
                "minecraft:data_component_type":{"entries":{
                    "minecraft:stored_enchantments":{"protocol_id":45}
                }}
            }"#,
                    )
                    .unwrap(),
                );
                std::sync::Arc::make_mut(&mut remote.registries).add(RegistryData {
                    registry: "minecraft:enchantment".into(),
                    entries: vec![RegistryEntry {
                        id: "minecraft:mending".into(),
                        data: None,
                    }],
                });
                let current_menu = |host: &dyn ClientHost| {
                    host.local_player().unwrap().container_menu(host).unwrap()
                };
                let inventory =
                    current_menu(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp,
                    });
                assert_eq!(
                    inventory.merchant_offers(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }
                    ),
                    Ok(None)
                );

                let window = 3;
                game.remote_open_merchant(lp, window, String::new(), Text::literal("Merchant"));
                let menu = current_menu(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp,
                });
                assert_eq!(
                    menu.merchant_offers(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }
                    ),
                    Ok(Some(vec![]))
                );
                assert_eq!(
                    menu.selected_trade(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None,
                    "no offers yet, nothing selected"
                );
                let player = menu.fields().player;
                let foreign_record = mod_api::PlayerRecord::new(player.record().get() + 1).unwrap();
                let foreign = mod_api::__private::game::menu_ref(
                    mod_api::__private::game::player_ref(player.epoch(), foreign_record, 99),
                    window,
                    menu.fields().generation,
                );
                assert_eq!(
                    foreign.merchant_offers(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }
                    ),
                    Ok(None)
                );

                let discounted_book = play::NetOffer {
                    cost_a: Stack::new(1, 10).into(),
                    cost_b: Some(Stack::new(2, 1).into()),
                    result: Stack {
                        added: vec![(STORED_ENCHANTMENTS, Component::Enchantments(vec![(0, 1)]))],
                        ..Stack::new(3, 1)
                    },
                    out_of_stock: false,
                    uses: 2,
                    max_uses: 12,
                    xp: 5,
                    special_price: -3,
                    price_multiplier: 0.5,
                    demand: 1,
                };
                let exhausted = play::NetOffer {
                    result: Stack::new(2, 1),
                    cost_b: None,
                    out_of_stock: true,
                    ..discounted_book.clone()
                };
                game.handle_packet(
                    lp,
                    play::Clientbound::MerchantOffers(play::MerchantOffers {
                        container: window,
                        offers: vec![discounted_book, exhausted],
                        level: 2,
                        xp: 10,
                        show_progress: true,
                        can_restock: true,
                    }),
                )
                .unwrap();
                let offers = menu
                    .merchant_offers(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp,
                    })
                    .unwrap()
                    .unwrap();
                let [book, exhausted] = offers.as_slice() else {
                    panic!("expected both synchronized offers");
                };
                let item = |id| mod_api::__private::item_key(id).unwrap();
                assert_eq!(book.base_cost_a.stack.item(), item("minecraft:emerald"));
                assert_eq!(book.base_cost_a.stack.count(), 10);
                let second = &book.cost_b.as_ref().unwrap().stack;
                assert_eq!((second.item(), second.count()), (item("minecraft:book"), 1));
                assert_eq!(
                    (book.result.item(), book.result.count()),
                    (item("minecraft:enchanted_book"), 1)
                );
                assert_eq!(
                    book.result
                        .components()
                        .unwrap()
                        .as_nbt()
                        .get_str("minecraft:stored_enchantments"),
                    Some(&Tag::compound([("minecraft:mending", Tag::Int(1))])),
                );
                assert_eq!((book.uses, book.max_uses, book.xp), (2, 12, 5));
                assert_eq!(
                    (book.special_price_diff, book.demand, book.price_multiplier),
                    (-3, 1, 0.5)
                );
                assert_eq!(
                    book.cost_a_count(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(12)
                );
                assert!(!book.out_of_stock());
                assert_eq!(exhausted.result.item(), item("minecraft:book"));
                assert!(exhausted.cost_b.is_none());
                assert!(exhausted.out_of_stock());

                // Starts on offer 0; selecting moves the hint, while out-of-range indices and foreign handles are no-ops.
                macro_rules! at_ref {
                    () => {
                        sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp,
                        }
                    };
                }
                assert_eq!(menu.selected_trade(&at_ref!()), Some(0));
                assert_eq!(foreign.selected_trade(&at_ref!()), None);
                assert!(menu.select_trade(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp: &mut *lp,
                    },
                    1,
                ));
                assert_eq!(menu.selected_trade(&at_ref!()), Some(1));
                assert!(!menu.select_trade(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp: &mut *lp,
                    },
                    2,
                ));
                assert!(!foreign.select_trade(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp: &mut *lp,
                    },
                    0,
                ));
                assert_eq!(menu.selected_trade(&at_ref!()), Some(1));

                // The server may reuse the window id, but not the handle's generation.
                game.remote_open_merchant(lp, window, String::new(), Text::literal("Merchant"));
                let replacement =
                    current_menu(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp,
                    });
                assert_eq!(
                    menu.merchant_offers(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }
                    ),
                    Ok(None)
                );
                assert_eq!(
                    replacement.merchant_offers(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }
                    ),
                    Ok(Some(vec![]))
                );
                game.remote_close_local(lp);
                assert_eq!(
                    replacement.merchant_offers(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }
                    ),
                    Ok(None)
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn client_player_state_reads_its_own_copy_only() {
    use super::native_entity_refs::tests::with_client_game;
    use sunrise_client_gameplay::game::client_side::native_client_session::tests::logged_client;
    use sunrise_core::geometry::Vec3;
    use sunrise_items::items::ItemStack;
    use sunrise_level::chunk::Chunk;
    use sunrise_sim::{
        motion::{MotionWorld, PlayerMotion},
        pose::Pose,
    };
    mod_platform::testing::with_mods(Default::default(), || {
        with_client_game(|game| {
            game.with_here(|game, lp2| {
                let _server = logged_client(game, lp2);
                game.client
                    .streaming
                    .insert_remote(&mut lp2.common.lv.world, Chunk::empty(0, 0));
                lp2.common.pl.player.set_live(PlayerMotion::new(
                    game.common.motion,
                    Vec3::new(8.5, 64.0, 8.5),
                ));
                let local = game.local_player().unwrap();
                let entity = {
                    let at = sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: &*game,
                        lp: &*lp2,
                    };
                    let host: &dyn mod_api::Host = &at;
                    local.body(host).unwrap().entity()
                };
                let living = mod_api::LivingRef::new(entity);
                let other = mod_api::EntityRef::new(
                    entity.epoch(),
                    mod_api::EntityId::new(99).unwrap(),
                    mod_api::Incarnation::ENTITY,
                );
                let other_living = mod_api::LivingRef::new(other);
                let other_player = mod_api::__private::game::player_ref(
                    entity.epoch(),
                    mod_api::PlayerRecord::new(99).unwrap(),
                    99,
                );
                let air = lp2.common.lv.world.air;
                let lava = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:lava")
                    .unwrap();
                lp2.common.pl.inventory[5] = Some(ItemStack::new("minecraft:stone", 3));
                for flag in [true, false] {
                    lp2.common
                        .lv
                        .world
                        .set(8, 64, 8, if flag { lava } else { air })
                        .unwrap();
                    {
                        let body = lp2.common.pl.player.as_mut().unwrap();
                        body.fluids.first_tick = false;
                    }
                    {
                        let level = game.native_client_level();
                        let remote = game.client.remote.as_ref().unwrap();
                        let side = sunrise_gameplay_common::game_side!(lp2;
                            game.common,
                            sunrise_gameplay_common::game::native_surface::SideMeta::without_actor(None, level, false),
                            &remote.features,
                            remote.tags.as_ref()
                        );
                        let damage_tags = sunrise_entity_data::damage::test_generation(&[]);
                        let mut world = MotionWorld {
                            side: &side,
                            entities: &[],
                            player: lp2.common.pl.player.as_mut().unwrap(),
                            scene: &mut lp2.common.lv.world,
                            assets: &game.common.pack.assets,
                            collision_binding: game.common.collision,
                            resources: game.common.motion,
                            game_time: game.common.level_data.game_time,
                            health_rules: game.common.level_data.health_rules,
                            health: &game.common.health_resources,
                            tag_items: None,
                            damage_tags: &damage_tags,
                            loop_context: &game.common.loop_context,
                            damage_hooks: &game.common.damage_hooks,
                            block_registries: None,
                        };
                        world.fluid_base_tick().unwrap();
                    }
                    let body = lp2.common.pl.player.as_mut().unwrap();
                    body.ground.on_ground = flag;
                    body.fluids.was_touching_water = flag;
                    body.swimming = flag;
                    body.sprinting = flag;
                    body.pose = if flag {
                        Pose::Crouching
                    } else {
                        Pose::Standing
                    };
                    body.local_crouching = flag;
                    body.no_jump_delay = if flag { 10 } else { 0 };
                    body.air = if flag { 87 } else { 12 };
                    let host = &sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: &*game,
                        lp: &*lp2,
                    } as &dyn mod_api::ClientHost;
                    assert_eq!(entity.on_ground(host), Some(flag));
                    assert_eq!(entity.is_in_water(host), Some(flag));
                    assert_eq!(entity.is_in_lava(host), Some(flag));
                    assert_eq!(entity.is_swimming(host), Some(flag));
                    assert_eq!(entity.is_sprinting(host), Some(flag));
                    assert_eq!(
                        entity.pose(host),
                        Some(if flag { "crouching" } else { "standing" })
                    );
                    assert_eq!(entity.is_crouching(host), Some(flag));
                    assert_eq!(living.no_jump_delay(host), Some(if flag { 10 } else { 0 }));
                    assert_eq!(entity.air_supply(host), Some(if flag { 87 } else { 12 }));
                    assert_eq!(entity.max_air_supply(host), Some(300));
                    assert_eq!(other.on_ground(host), None);
                    assert_eq!(other.is_in_water(host), None);
                    assert_eq!(other.is_in_lava(host), None);
                    assert_eq!(other.is_swimming(host), None);
                    assert_eq!(other.is_sprinting(host), None);
                    assert_eq!(other.pose(host), None);
                    assert_eq!(other.is_crouching(host), None);
                    assert_eq!(other_living.no_jump_delay(host), None);
                    assert_eq!(other.air_supply(host), None);
                    assert_eq!(other.max_air_supply(host), None);
                    local
                        .with_inventory(host, |view| {
                            let mut slots = view.iter();
                            let (slot, stack) = slots.next().unwrap();
                            assert_eq!((slot, stack.count()), (5, 3));
                            assert!(slots.next().is_none());
                        })
                        .unwrap();
                    assert_eq!(other_player.with_inventory(host, |_| ()), None);
                    assert_eq!(local.with_ender_chest(host, |_| ()), None);
                }
                let body = lp2.common.pl.player.as_mut().unwrap();
                body.pose = Pose::Crouching;
                body.local_crouching = false;
                let host = &sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: &*game,
                    lp: &*lp2,
                } as &dyn mod_api::ClientHost;
                assert_eq!(entity.pose(host), Some("crouching"));
                assert_eq!(entity.is_crouching(host), Some(false));
                let body = lp2.common.pl.player.as_mut().unwrap();
                body.pose = Pose::Standing;
                body.local_crouching = true;
                let host = &sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: &*game,
                    lp: &*lp2,
                } as &dyn mod_api::ClientHost;
                assert_eq!(entity.pose(host), Some("standing"));
                assert_eq!(entity.is_crouching(host), Some(true));
            });
        });
    });
}

/// `ClientLevel.tickRateManager()`: the rate, freeze and steps the ticking packets set
/// (`handleTickingState` / `handleTickingStep`), from `Login` on, before any player is placed;
/// none before a client level exists.
#[test]
#[ignore = "daily"]
fn tick_rate_reads_the_clients_tick_rate_manager() {
    use sunrise_protocol::{
        connection::Pipe,
        packets::play::{self, Clientbound as C},
    };
    mod_platform::testing::with_mods(Vec::<mod_api::ModEntry>::new().into(), || {
        super::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                let read =
                    |game: &sunrise_client_gameplay::game::ClientGame<'_>,
                     lp: &sunrise_client_gameplay::game::ClientTurn| {
                        mod_api::prelude::ClientViewClientHost::tick_rate(
                            &sunrise_client_gameplay::game::client_side::ClientAtRef {
                                g: game,
                                lp,
                            },
                        )
                    };
                assert!(game.native_client_level().is_none());
                assert_eq!(read(game, lp), None);
                let (client, _server) = Pipe::pair();
                game.connect_local(lp, client, "TickRateTest").unwrap();
                assert_eq!(read(game, lp), None, "connected, but no level before Login");
                let spawn = play::SpawnInfo {
                    dimension_type: 0,
                    dimension: "minecraft:overworld".into(),
                    seed: 0,
                    game_type: 0,
                    previous_game_type: None,
                    debug: false,
                    flat: false,
                    last_death: None,
                    portal_cooldown: 0,
                    sea_level: 63,
                };
                game.handle_packet(
                    lp,
                    C::Login(play::Login {
                        player_id: 7,
                        hardcore: false,
                        levels: vec![spawn.dimension.clone()],
                        max_players: 1,
                        chunk_radius: 2,
                        simulation_distance: 2,
                        reduced_debug_info: false,
                        show_death_screen: true,
                        limited_crafting: false,
                        spawn,
                        online_mode: false,
                        enforces_secure_chat: false,
                    }),
                )
                .unwrap();
                lp.common.pl.player.clear();
                let before = read(game, lp).expect("Login makes the client level");
                assert_eq!(before.tick_rate, 20.0);
                game.handle_packet(
                    lp,
                    C::TickingState(play::TickingState {
                        rate: 5.0,
                        frozen: true,
                    }),
                )
                .unwrap();
                game.handle_packet(lp, C::TickingStep(play::TickingStep { steps: 7 }))
                    .unwrap();
                assert_eq!(
                    read(game, lp),
                    Some(mod_api::ClientTickRate {
                        tick_rate: 5.0,
                        frozen: true,
                        frozen_ticks_to_run: 7,
                    }),
                    "read before the player is placed"
                );
            });
        });
    });
}

/// A client reads a tracked player's and a tracked mob's pose from the `DATA_POSE` the server
/// sent, and has no jump cooldown for either.
#[test]
#[ignore = "daily"]
fn client_tracked_entities_read_their_synced_pose() {
    use super::native_entity_refs::tests::with_client_game;
    use sunrise_client_gameplay::game::client_side::native_client_session::tests::logged_client;
    use sunrise_protocol::packets::play::{self, Clientbound as C};
    fn add_entity(
        game: &sunrise_client_gameplay::game::ClientGame<'_>,
        id: i32,
        uuid: u128,
        kind: &str,
    ) -> C {
        let kind = game
            .client
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:entity_type")
            .unwrap()
            .id(kind)
            .unwrap();
        C::AddEntity(play::AddEntity {
            id,
            uuid,
            kind,
            position: [2.5, 64.0, 2.5],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        })
    }
    mod_platform::testing::with_mods(Default::default(), || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let _server = logged_client(game, lp);
                let player_uuid = 0x5e4d_0001_u128;
                game.handle_packet(
                    lp,
                    C::PlayerInfoUpdate(play::PlayerInfoUpdate {
                        actions: 0x01 | 0x04 | 0x08,
                        entries: vec![play::PlayerInfo {
                            uuid: player_uuid,
                            name: Some("Tracked".into()),
                            game_mode: Some(0),
                            listed: Some(true),
                            ..play::PlayerInfo::default()
                        }],
                    }),
                )
                .unwrap();
                let pkt = add_entity(game, 301, player_uuid, "minecraft:player");
                game.handle_packet(lp, pkt).unwrap();
                let pkt = add_entity(game, 302, 0x5e4d_0002, "minecraft:zombie");
                game.handle_packet(lp, pkt).unwrap();
                // As SetEntityData's DATA_POSE leaves them: a player's in `synced_pose`, a mob's in
                // `pose` (crouching is 5, swimming 3).
                let player_key = game.client.replicas.key_by_wire_i32(301).unwrap();
                let zombie_key = game.client.replicas.key_by_wire_i32(302).unwrap();
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(player_key)
                    .unwrap()
                    .extra
                    .synced_pose = 5;
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(zombie_key)
                    .unwrap()
                    .extra
                    .pose = 3;
                let player = game.entity(lp, 301).expect("the tracked player");
                let zombie = game.entity(lp, 302).expect("the tracked zombie");
                let host = &sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: &*game,
                    lp: &*lp,
                } as &dyn mod_api::ClientHost;
                assert_eq!(player.pose(host), Some("crouching"));
                assert_eq!(player.is_crouching(host), Some(true));
                assert_eq!(zombie.pose(host), Some("swimming"));
                assert_eq!(zombie.is_crouching(host), Some(false));
                for entity in [player, zombie] {
                    assert_eq!(mod_api::LivingRef::new(entity).no_jump_delay(host), None);
                }
            })
        });
    });
}

/// A server reads a mob's jump cooldown, `LivingEntity.noJumpDelay`, from its own body.
#[test]
#[ignore = "daily"]
fn a_server_reads_a_mobs_jump_cooldown() {
    use std::sync::Arc;
    use sunrise_core::nbt::{Compound, Tag};
    use sunrise_level::chunk::Chunk;
    with_game(|game| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            game.native_level_opened(lp, sunrise_gameplay_common::game::Dim::Overworld);
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            lp.lv.streaming.forced.insert((0, 0));
            game.native_joins_skip(lp);
            let nbt: Compound = [("NoAI".into(), Tag::Byte(1))].into_iter().collect();
            let level = game
                .level(lp, "minecraft:overworld")
                .expect("the overworld");
            let entity = game
                .level_summon(lp, level, "minecraft:pig", [1.5, 70.0, 1.5], nbt)
                .expect("a level write")
                .expect("a pig");
            let id = entity.id();
            let key = lp.common.lv.store.by_id(id).unwrap().entity_key().unwrap();
            for delay in [7, 0] {
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(key)
                    .unwrap()
                    .ai
                    .no_jump_delay = delay;
                let host = &sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp,
                } as &dyn mod_api::Host;
                assert_eq!(
                    mod_api::LivingRef::new(entity).no_jump_delay(host),
                    Some(delay)
                );
            }
        })
    });
}

/// The HUD clock is a client clock: pause stops it, server freeze does not.
#[test]
#[ignore = "daily"]
fn gui_ticks_follow_unpaused_client_ticks() {
    mod_platform::testing::with_mods(Vec::<mod_api::ModEntry>::new().into(), || {
        super::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                assert_eq!(game.gui_ticks(), 0);
                game.client_tick_steps(lp, 2, None).unwrap();
                assert_eq!(game.gui_ticks(), 2);
                game.pause = true;
                game.client_tick_steps(lp, 3, None).unwrap();
                assert_eq!(game.gui_ticks(), 2);
                game.pause = false;
                game.clock.set_frozen(true);
                game.client_tick_steps(lp, 1, None).unwrap();
                assert_eq!(game.gui_ticks(), 3);
                game.client.gui_ticks = i32::MAX;
                game.client_tick_steps(lp, 1, None).unwrap();
                assert_eq!(game.gui_ticks(), i32::MIN);
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn client_abilities_follow_predicted_flying_between_packets() {
    use super::native_entity_refs::tests::with_client_game;
    use sunrise_client_gameplay::game::client_side::native_client_session::tests::logged_client;
    use sunrise_core::geometry::Vec3;
    use sunrise_protocol::packets::play;
    use sunrise_sim::motion::PlayerMotion;
    mod_platform::testing::with_mods(Default::default(), || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let _server = logged_client(game, lp);
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
                game.handle_packet(
                    lp,
                    play::Clientbound::PlayerAbilities(play::PlayerAbilities {
                        flags: 4,
                        flying_speed: 0.1,
                        walking_speed: 0.2,
                    }),
                )
                .unwrap();
                let local = game.local_player().unwrap();
                for flying in [true, false] {
                    lp.common.pl.player.as_mut().unwrap().flying = flying;
                    let abilities = local
                        .abilities(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: &*game,
                            lp: &*lp,
                        } as &dyn mod_api::ClientHost)
                        .unwrap();
                    assert_eq!(abilities.flying, flying);
                    assert!(abilities.may_fly);
                    assert!(!abilities.invulnerable);
                    assert!(!abilities.instabuild);
                    assert_eq!((abilities.fly_speed, abilities.walk_speed), (0.1, 0.2));
                }
            })
        });
    });
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_menu_refs_common::NativeMenuRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

/// `EntityRef::pose` as a mod reads it on the server.
fn pose_of(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    entity: mod_api::EntityRef,
) -> Option<&'static str> {
    let host =
        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp } as &dyn mod_api::Host;
    entity.pose(host)
}

/// `EntityRef::set_pose` lays a mob down: pose, box and `DATA_POSE` follow it, and a warden, a villager in bed, a mannequin and a stale handle are refused.
#[test]
#[ignore = "daily"]
fn set_pose_lays_a_mob_down_and_the_clients_are_sent_it() {
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::{ServerGame, server_side::ServerTurn};
    use sunrise_level::chunk::Chunk;
    use sunrise_sim::mobs::{Mob, mob_synced_ref, sync};
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase, EntityPose},
        cold::ColdBase,
    };
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let kinds = [
                "minecraft:cow",
                "minecraft:warden",
                "minecraft:villager",
                "minecraft:mannequin",
            ];
            let mut keys = Vec::new();
            for (i, kind) in kinds.iter().enumerate() {
                let kind = game.res.mob_types().get(*kind).unwrap().clone();
                let mob = Mob::new(kind, 0.0);
                let id = 50 + i as u32;
                let base = EntityBase::new(
                    mod_api::EntityId::new(id).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, id as i32],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                keys.push(game.admit_new_mob(lp, base, ColdBase::new(), mob));
            }
            game.server.next_entity = game.server.next_entity.max(53);
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
            let cow = game.entity(lp, 50).unwrap();
            let size = |game: &ServerGame<'_>, lp: &ServerTurn| {
                let [min, max] = game.entity_bounding_box(lp, cow).unwrap();
                (
                    max[0] - min[0],
                    max[1] - min[1],
                    game.entity_eye_height(lp, cow).unwrap(),
                )
            };
            let sent = |game: &mut ServerGame<'_>, lp: &mut ServerTurn| {
                game.sync_and_drain_mob(lp, keys[0]);
                let synced = mob_synced_ref(&lp.common.lv.store, keys[0]).unwrap();
                Some(synced.pose())
                    .filter(|pose| *pose != EntityPose::Standing)
                    .map(EntityPose::id)
            };
            // EntityType.COW: 0.9 by 1.4, eyes at 1.3.
            assert_eq!(pose_of(game, lp, cow), Some("standing"));
            let (width, height, eyes) = size(game, lp);
            assert_eq!((width as f32, height as f32, eyes as f32), (0.9, 1.4, 1.3));
            assert_eq!(sent(game, lp), None);

            assert!(game.entity_set_pose(lp, cow, mod_api::Pose::Sleeping, false));
            assert_eq!(pose_of(game, lp, cow), Some("sleeping"));
            let (width, height, eyes) = size(game, lp);
            assert_eq!(
                (width as f32, height as f32, eyes as f32),
                (0.2, 0.2, 0.2),
                "LivingEntity.SLEEPING_DIMENSIONS"
            );
            // Sent as DATA_POSE (index 6); a client that takes it up has the pose and box.
            assert_eq!(sent(game, lp), Some(2));
            let mut client = lp.common.lv.bodies.mobs.get(keys[0]).unwrap().clone();
            let client_base = *lp.common.lv.store.base(keys[0]).unwrap();
            sync::set_pose(&mut client, &client_base, 0);
            sync::set_pose(&mut client, &client_base, sent(game, lp).unwrap() as u8);
            assert_eq!(client.pose(), mod_api::Pose::Sleeping);
            assert_eq!(
                client.dims(),
                (0.2_f32.into(), 0.2_f32.into(), 0.2_f32.into())
            );

            assert!(game.entity_set_pose(lp, cow, mod_api::Pose::Standing, false));
            assert_eq!(pose_of(game, lp, cow), Some("standing"));
            assert_eq!(sent(game, lp), None);
            let (width, height, _) = size(game, lp);
            assert_eq!((width as f32, height as f32), (0.9, 1.4));

            // A warden's pose is its own state's; the entity is untouched.
            let warden = game.entity(lp, 51).unwrap();
            assert!(!game.entity_set_pose(lp, warden, mod_api::Pose::Sleeping, false));
            assert_eq!(pose_of(game, lp, warden), Some("standing"));
            // A villager in bed reads sleeping whatever its pose field says, so the write is refused.
            let villager = game.entity(lp, 52).unwrap();
            lp.common
                .lv
                .bodies
                .mobs
                .get_mut(keys[2])
                .unwrap()
                .extra
                .ints[1] = 1;
            assert!(!game.entity_set_pose(lp, villager, mod_api::Pose::Standing, false));
            assert_eq!(pose_of(game, lp, villager), Some("sleeping"));
            // A mannequin's pose is its avatar stance.
            let mannequin = game.entity(lp, 53).unwrap();
            assert!(!game.entity_set_pose(lp, mannequin, mod_api::Pose::Sleeping, false));
            assert_eq!(pose_of(game, lp, mannequin), Some("standing"));
            let stale = mod_api::EntityRef::new(
                mod_api::WorldEpoch::new(cow.epoch().get() + 1),
                cow.id(),
                mod_api::Incarnation::ENTITY,
            );
            assert!(!game.entity_set_pose(lp, stale, mod_api::Pose::Sleeping, false));
        });
    });
}

/// `EntityRef::set_pose` on a player sets its pose and box, parked or in its turn, `hold` survives turns, and a pose a player cannot take is refused.
#[test]
#[ignore = "daily"]
fn set_pose_sets_a_players_pose_and_box_and_hold_survives_a_turn() {
    use sunrise_gameplay::game::{ServerGame, server_side::ServerTurn};
    use sunrise_sim::pose::Pose;
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let host = sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp };
            let entity = game.player(lp, 13).unwrap().body(&host).unwrap().entity();
            // A guest has no body until its first turn.
            assert!(game.as_player(lp, 13, |_, _| ()).is_some());
            let height = |game: &ServerGame<'_>, lp: &ServerTurn| {
                let [min, max] = game.entity_bounding_box(lp, entity).unwrap();
                (max[1] - min[1]) as f32
            };
            let shown = |game: &ServerGame<'_>| {
                let lan = game.server.lan.as_ref().unwrap();
                lan.hub.guest_read(13, &game.server.players).unwrap().pose()
            };
            assert_eq!(pose_of(game, lp, entity), Some("standing"));
            assert_eq!(height(game, lp), 1.8);

            assert!(game.entity_set_pose(lp, entity, mod_api::Pose::Swimming, false));
            assert_eq!(pose_of(game, lp, entity), Some("swimming"));
            assert_eq!(height(game, lp), 0.6, "Avatar.POSES: crawling is 0.6 tall");
            assert_eq!(shown(game), Pose::Swimming);

            // Roaring is not a pose a player takes: refused, nothing changes.
            assert!(!game.entity_set_pose(lp, entity, mod_api::Pose::Roaring, true));
            assert_eq!(pose_of(game, lp, entity), Some("swimming"));

            // Held: kept on the body through the turn boundary, and inside the turn.
            assert!(game.entity_set_pose(lp, entity, mod_api::Pose::Sleeping, true));
            let held = |game: &ServerGame<'_>| {
                let lan = game.server.lan.as_ref().unwrap();
                let guest = lan.hub.guest_read(13, &game.server.players).unwrap();
                guest.body.body.motion().and_then(|motion| motion.held_pose)
            };
            assert_eq!(held(game), Some(Pose::Sleeping));
            assert_eq!(height(game, lp), 0.2);
            let mut in_turn = None;
            game.as_player(lp, 13, |game, lp| {
                in_turn = Some((
                    pose_of(game, lp, entity),
                    game.entity_set_pose(lp, entity, mod_api::Pose::Crouching, true),
                ));
            });
            assert_eq!(in_turn, Some((Some("sleeping"), true)));
            assert_eq!(held(game), Some(Pose::Crouching));
            assert_eq!(shown(game), Pose::Crouching);
            assert_eq!(height(game, lp), 1.5);

            // Released: the next pose update takes the desired pose again.
            assert!(game.entity_set_pose(lp, entity, mod_api::Pose::Standing, false));
            assert_eq!(held(game), None);
            assert_eq!(pose_of(game, lp, entity), Some("standing"));
            let stale = mod_api::EntityRef::new(
                mod_api::WorldEpoch::new(entity.epoch().get() + 1),
                entity.id(),
                mod_api::Incarnation::ENTITY,
            );
            assert!(!game.entity_set_pose(lp, stale, mod_api::Pose::Swimming, false));

            // Without minecraft:scale the body cannot size a new pose: the write fails and holds nothing.
            let bits = |v: f64| format!("{:016x}", v.to_bits());
            let catalog =
                sunrise_world::attributes::entity::Catalog::from_json(&serde_json::json!({
                    "data_version": sunrise_world::DATA_VERSION,
                    "attributes": [{"id": "minecraft:max_health", "default": bits(20.0), "syncable": true}],
                    "entities": {"minecraft:player": {"minecraft:max_health": bits(20.0)}},
                }))
                .unwrap();
            let next: Box<dyn sunrise_world::attributes::live::Identities> = Box::new(|| 0);
            let attributes = sunrise_world::attributes::live::LiveAttributes::new(
                std::sync::Arc::new(catalog),
                "minecraft:player",
                &[0],
                next,
            )
            .unwrap();
            let key = game.server.lan.as_ref().unwrap().hub.guest(13).unwrap().player;
            let mut body = game.server.players.get_mut(key).unwrap().body_parts();
            body.body.motion_mut().unwrap().attributes = attributes;
            assert!(!game.entity_set_pose(lp, entity, mod_api::Pose::Swimming, true));
            assert_eq!(held(game), None);
        });
    });
}
