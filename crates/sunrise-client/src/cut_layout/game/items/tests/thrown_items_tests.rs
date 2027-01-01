//! The random behind a thrown item and behind an item's sound: the thrower's
//! own (`Entity.random`, `LivingEntity.createItemStackToDrop`) or a client's
//! (`ClientPacketListener.random`), never the level's, whose draws are what
//! random ticks, leaf decay and spawns come from.
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::game_tests::tests::server_game;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
#[cfg(feature = "client")]
use sunrise_protocol::entity_data::{Value, serializer};
#[cfg(feature = "client")]
use sunrise_protocol::item::Stack;
#[cfg(feature = "client")]
use sunrise_protocol::packets::play::{self, Clientbound as C};

/// A game with the player standing at 8.5 70 8.5 in a ticking chunk, with the
/// positional sounds it plays recorded.
pub(crate) fn standing_game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> sunrise_gameplay::game::game_tests::tests::TestServerGame<'a> {
    let mut fixture = server_game(resources);
    let feet = Vec3::new(8.5, 70.0, 8.5);
    {
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            lp.common
                .pl
                .player
                .set_live(sunrise_sim::motion::PlayerMotion::new(game.motion, feet));
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            lp.common.load_ticking_neighbourhood(0, 0);
            game.update_chunk_tickets(lp);
            assert!(game.entity_ticking_area(lp)(8, 8));
            game.server.ticked_entities_through = u32::MAX;
            game.start_audio_capture();
        });
    }
    fixture
}

#[cfg(feature = "client")]
fn server_sound(game: &mut sunrise_gameplay::game::ServerGame<'_>, event: &str) -> (f32, f32) {
    let heard = std::mem::take(&mut game.server.pending_sounds);
    let sound = heard
        .iter()
        .find(|s| s.event == event)
        .unwrap_or_else(|| panic!("no {event} sound among {heard:?}"));
    (sound.volume, sound.pitch)
}

#[cfg(feature = "client")]
#[allow(unused_imports)]
pub(crate) use crate::game::client_side::item_entities_client::thrown_items_tests::sound;

/// `Player.createItemStackToDrop(false)`: the drop key's throw is 0.3 along
/// the view (level facing, so +z) and 0.1 up, scattered by the thrower's own
/// random, which the level's draws never see.
#[test]
#[ignore = "daily"]
fn a_thrown_item_takes_the_throwers_random_not_the_levels() {
    let mut resources = None;
    let mut fixture = standing_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        lp.common.pl.yaw = 0.0;
        lp.common.pl.pitch = 0.0;
        lp.common.pl.inventory[lp.common.pl.selected] = Some(ItemStack::new("minecraft:stone", 4));
        let level = lp.common.lv.world.random.get().state();
        game.drop_held_item(lp, false);
        let (key, _) = lp
            .common
            .lv
            .bodies
            .items
            .iter()
            .last()
            .expect("the drop key threw the stack");
        let velocity = lp.common.lv.store.base(key).unwrap().velocity;
        assert!(
            (velocity.z - 0.3).abs() <= 0.02,
            "the eye throw goes 0.3 along the view: {velocity:?}"
        );
        assert!(velocity.x.abs() <= 0.02, "{velocity:?}");
        assert!((0.0..=0.2).contains(&velocity.y), "{velocity:?}");
        assert_eq!(
            lp.common.lv.world.random.get().state(),
            level,
            "the throw drew from the level's random"
        );
        // The next throw scatters differently: the thrower's stream is live.
        game.drop_held_item(lp, false);
        let (key, _) = lp.common.lv.bodies.items.iter().last().unwrap();
        assert_ne!(lp.common.lv.store.base(key).unwrap().velocity, velocity);
        assert_eq!(lp.common.lv.world.random.get().state(), level);
    });
}

/// `Player.dropEquipment` -> `Inventory.dropAll(randomly)`: each stack a dying
/// player lets go rises 0.2, scattered by the thrower's own random.
#[test]
#[ignore = "daily"]
fn a_death_scatter_takes_the_throwers_random_not_the_levels() {
    let mut resources = None;
    let mut fixture = standing_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        lp.common.pl.inventory[0] = Some(ItemStack::new("minecraft:stone", 2));
        let level = lp.common.lv.world.random.get().state();
        game.drop_inventory(
            lp,
            [8.5, 70.0, 8.5],
            &sunrise_gameplay_common::game::creatures::DyingDrops {
                entity: 0,
                kind: "minecraft:player",
                player: None,
                source: None,
                recently_hit: false,
            },
        );
        let (key, _) = lp
            .common
            .lv
            .bodies
            .items
            .iter()
            .next()
            .expect("the stack was thrown");
        let velocity = lp.common.lv.store.base(key).unwrap().velocity;
        assert_eq!(velocity.y, f64::from(0.2f32), "a scatter rises 0.2");
        assert!(velocity.x.abs() <= 0.5 && velocity.z.abs() <= 0.5);
        assert_eq!(
            lp.common.lv.world.random.get().state(),
            level,
            "the scatter drew from the level's random"
        );
    });
}

/// `ClientPacketListener.handleTakeItemEntity` pitches the pickup from the
/// client's own random; `GiveCommand.giveItem` uses the player's. Neither is
/// the level's, which random ticks draw from.
#[cfg(feature = "client")]
#[test]
#[ignore = "daily"]
fn a_pickup_pitch_is_not_drawn_from_the_levels_random() {
    use sunrise_core::random::{EntityRandom, LegacyRandom};
    use sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases;
    use sunrise_gameplay::game::native_guest_turn_tests::with_guests;
    use {
        sunrise_gameplay_common::game::server_side::native_sound_refs::tests::guest,
        sunrise_gameplay_common::game::server_side::native_sound_refs::tests::packets,
    };

    if run_fresh_cases(
        "cut_layout::game::server_side::item_entities::thrown_items_tests::a_pickup_pitch_is_not_drawn_from_the_levels_random",
        "SUNRISE_PICKUP_PITCH_CASE",
        &["pickup"],
    ) {
        return;
    }
    let mut resources = None;
    let mut fixture = standing_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.spawn_item(
            lp,
            ItemStack::new("minecraft:stone", 2),
            [8.5, 70.0, 8.5],
            [0.0; 3],
            0,
        );
        let level = lp.common.lv.world.random.get().state();
        game.tick_entities_walk(lp, true).unwrap();
        assert!(
            lp.common.lv.bodies.items.iter().len() == 0,
            "the item was picked up"
        );
        assert_eq!(
            lp.common.lv.world.random.get().state(),
            level,
            "the pickup drew from the level's random"
        );

        with_guests(|game| {
            game.with_turn(|game, lp| {
                let at = [3.0, 64.0, 5.0];
                let (mut listener, rx) = guest(14, 14, at);
                let server = &mut game.server;
                listener.player = sunrise_sim::lan::PlayerSlab::allocate(
                    &mut server.players,
                    sunrise_sim::lan::ActorIdentity {
                        conn: listener.conn,
                        uuid: listener.uuid,
                        entity_id: listener.entity_id,
                        fake: listener.is_fake(),
                        name: listener.name.as_str().into(),
                    },
                )
                .unwrap();
                let hub = &mut server.lan.as_mut().unwrap().hub;
                hub.guests.push(listener, &mut server.players);
                let C::Sound(pickup) =
                    hub.sound_packet("minecraft:entity.item.pickup", at, 0.2, 2.0, 7, 0)
                else {
                    unreachable!();
                };
                game.build_registries();
                game.as_player(lp, 12, |_game, lp| {
                    lp.common.pl.player.as_mut().unwrap().random =
                        EntityRandom::own(LegacyRandom::new(0x5eed));
                })
                .unwrap();
                let level = lp.common.lv.world.random.get().state();
                assert!(game.as_console(lp, |game, lp| {
                    game.run_command(lp, "give guest12 minecraft:stone 2")
                }));
                let sounds: Vec<_> = packets(&rx)
                    .into_iter()
                    .filter_map(|p| match p {
                        C::Sound(p) if p.sound == pickup.sound => {
                            Some((p.volume, p.pitch.to_bits()))
                        }
                        _ => None,
                    })
                    .collect();
                // Java Random(0x5eed): four draws for the fake item, then two for the pitch.
                assert_eq!(sounds, [(0.2, 0x3fdcbf84)]);
                assert_eq!(
                    lp.common.lv.world.random.get().state(),
                    level,
                    "/give drew from the level's random"
                );
            });
        });
    });
}

#[cfg(feature = "client")]
#[allow(unused_imports)]
pub(crate) use crate::game::client_side::item_entities_client::thrown_items_tests::with_remote_game;

/// `ClientPacketListener.handleTakeItemEntity`: a client pitches an item's and
/// an orb's pickup from its own random (`ClientPacketListener.random`), so a
/// pickup never draws the level's stream, which its particles and ambient
/// sounds share.
#[cfg(feature = "client")]
#[test]
#[ignore = "daily"]
fn a_client_pickup_sound_takes_the_listeners_random() {
    with_remote_game(|game| {
        game.with_here(|game, lp| {
            let builtin = game.client.remote.as_ref().unwrap().builtin.clone();
            let types = builtin.get("minecraft:entity_type").unwrap();
            let items = builtin.get("minecraft:item").unwrap();
            let add = |id: i32, kind: &str| {
                C::AddEntity(play::AddEntity {
                    id,
                    uuid: id as u128,
                    kind: types.id(kind).unwrap(),
                    position: [2.5, 64.0, 2.5],
                    velocity: [0.0; 3],
                    pitch: 0,
                    yaw: 0,
                    head_yaw: 0,
                    data: 0,
                })
            };
            game.handle_packet(lp, add(9, "minecraft:item")).unwrap();
            game.handle_packet(
                lp,
                C::SetEntityData(play::SetEntityData {
                    id: 9,
                    values: vec![(
                        8,
                        serializer::ITEM_STACK,
                        Value::Item(Some(Stack::new(items.id("minecraft:stone").unwrap(), 1))),
                    )],
                }),
            )
            .unwrap();
            game.handle_packet(lp, add(10, "minecraft:experience_orb"))
                .unwrap();
            let take = |item: i32| {
                C::TakeItemEntity(play::TakeItemEntity {
                    item,
                    player: 1,
                    amount: 1,
                })
            };
            let level = lp.common.lv.world.random.get().state();
            game.handle_packet(lp, take(9)).unwrap();
            let (volume, pitch) = sound(game, "minecraft:entity.item.pickup");
            assert_eq!(volume, 0.2);
            assert!((0.6..5.4).contains(&pitch), "pitch {pitch}");
            assert_eq!(
                lp.common.lv.world.random.get().state(),
                level,
                "the client's pickup drew from the level's random"
            );
            game.handle_packet(lp, take(10)).unwrap();
            let (volume, pitch) = sound(game, "minecraft:entity.experience_orb.pickup");
            assert_eq!(volume, 0.1);
            assert!((0.55..1.25).contains(&pitch), "pitch {pitch}");
            assert_eq!(
                lp.common.lv.world.random.get().state(),
                level,
                "the client's orb pickup drew from the level's random"
            );
        });
    });
}

/// `ClientPacketListener.handleTakeItemEntity` shrinks an item's stack by the amount taken and
/// removes the entity only once it is empty, so a survivor or a replacement stays in view.
#[cfg(feature = "client")]
#[test]
#[ignore = "daily"]
fn a_client_take_shrinks_an_item_and_removes_it_only_when_empty() {
    with_remote_game(|game| {
        game.with_here(|game, lp| {
            let builtin = game.client.remote.as_ref().unwrap().builtin.clone();
            let types = builtin.get("minecraft:entity_type").unwrap();
            let items = builtin.get("minecraft:item").unwrap();
            game.handle_packet(
                lp,
                C::AddEntity(play::AddEntity {
                    id: 9,
                    uuid: 9,
                    kind: types.id("minecraft:item").unwrap(),
                    position: [2.5, 64.0, 2.5],
                    velocity: [0.0; 3],
                    pitch: 0,
                    yaw: 0,
                    head_yaw: 0,
                    data: 0,
                }),
            )
            .unwrap();
            game.handle_packet(
                lp,
                C::SetEntityData(play::SetEntityData {
                    id: 9,
                    values: vec![(
                        8,
                        serializer::ITEM_STACK,
                        Value::Item(Some(Stack::new(items.id("minecraft:emerald").unwrap(), 8))),
                    )],
                }),
            )
            .unwrap();
            let take = |amount: i32| {
                C::TakeItemEntity(play::TakeItemEntity {
                    item: 9,
                    player: 1,
                    amount,
                })
            };
            game.handle_packet(lp, take(0)).unwrap();
            assert_eq!(
                lp.common
                    .lv
                    .bodies
                    .items
                    .iter()
                    .next()
                    .unwrap()
                    .1
                    .stack
                    .count,
                8,
                "an animation of nothing taken"
            );
            game.handle_packet(lp, take(3)).unwrap();
            assert_eq!(
                lp.common
                    .lv
                    .bodies
                    .items
                    .iter()
                    .next()
                    .unwrap()
                    .1
                    .stack
                    .count,
                5,
                "a partial pickup leaves the rest"
            );
            game.handle_packet(lp, take(5)).unwrap();
            let ids: Vec<u32> = lp
                .common
                .lv
                .bodies
                .items
                .iter()
                .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
                .collect();
            assert!(!ids.contains(&9), "an emptied stack goes");
        });
    });
}

/// `Entity.lavaHurt` pitches the burn sound from the item's own random, the
/// one its constructor drew from.
#[cfg(feature = "client")]
#[test]
#[ignore = "daily"]
fn a_burning_items_sound_is_not_drawn_from_the_levels_random() {
    let mut resources = None;
    let mut fixture = standing_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        let lava = game
            .pack
            .assets
            .registry
            .default_state("minecraft:lava")
            .unwrap();
        lp.common.lv.world.set(12, 70, 8, lava).unwrap();
        game.spawn_item(
            lp,
            ItemStack::new("minecraft:stone", 1),
            [12.5, 70.0, 8.5],
            [0.0; 3],
            0,
        );
        // `Entity.lavaHurt` sounds on the tenth tick of a contact that leaves the
        // item alive (`should_playLavaHurtSound`), so the item is about to be 10.
        let key = lp.common.lv.bodies.items.iter().next().unwrap().0;
        let mut base = *lp.common.lv.store.base(key).unwrap();
        base.tick_count = 9;
        game.commit_base(lp, key, &base);
        let level = lp.common.lv.world.random.get().state();
        game.tick_entities_walk(lp, true).unwrap();
        let (volume, pitch) = server_sound(game, "minecraft:entity.generic.burn");
        assert_eq!(volume, 0.4);
        // `2.0 + nextFloat * 0.4`.
        assert!((2.0..2.4).contains(&pitch), "pitch {pitch}");
        assert_eq!(
            lp.common.lv.world.random.get().state(),
            level,
            "the burn sound drew from the level's random"
        );
    });
}

#[cfg(feature = "client")]
use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
