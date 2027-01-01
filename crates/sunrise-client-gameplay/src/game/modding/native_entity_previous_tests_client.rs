#![cfg(all(test, feature = "client"))]
//! `EntityRef::previous_position`, `previous_rotation` and `is_alive` on a client:
//! the values kept when the tracked entity's tick began and its synced health.

use super::native_client_session::tests::logged_client;
use super::native_entity_refs::tests::with_client_game;
use crate::game::ClientGame;
use mod_api::{EntityId, Incarnation};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_level::chunk::Chunk;
use sunrise_protocol::entity_data::Value as EntityDataValue;
use sunrise_protocol::packets::play::{self, Clientbound as C};
use sunrise_sim::store::occupant::ClientOccupant;

/// A client logged in to a server, with the column at (0, 0) loaded, that the server told of
/// entity `id`, a `kind`, at (2.5, 64, 2.5).
fn client_with(
    game: &mut ClientGame<'_>,
    lp: &mut crate::game::ClientTurn,
    id: i32,
    kind: &str,
) -> sunrise_protocol::connection::Pipe {
    let server = logged_client(game, lp);
    game.client
        .streaming
        .insert_remote(&mut lp.common.lv.world, Chunk::empty(0, 0));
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
    game.handle_packet(
        lp,
        C::AddEntity(play::AddEntity {
            id,
            uuid: 0x4984_0000 + id as u128,
            kind,
            position: [2.5, 64.0, 2.5],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        }),
    )
    .unwrap();
    server
}

/// A client's copy of a walking villager: the client's entity pass keeps where its tick began.
#[test]
#[ignore = "daily"]
fn a_walking_villagers_previous_tick_on_a_client() {
    mod_platform::testing::with_mods(Default::default(), || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let _server = client_with(game, lp, 401, "minecraft:villager");
                let entity = game.entity(lp, 401).expect("the tracked villager");
                game.tick_remote_entities(lp, true);
                let key = game.client_entity_key(entity).expect("the villager's key");
                {
                    let mut edit = game.client.replica_store.edit();
                    let _ = edit.set_position(ClientOccupant(key), Vec3::new(3.0, 64.0, 2.25));
                    let (mut live, _) = edit.turn_view(key).expect("the villager's base");
                    live.set_rotation(45.0, 20.0);
                    edit.flush();
                }
                let host = &crate::game::client_side::ClientAtRef {
                    g: &*game,
                    lp: &*lp,
                };
                assert_eq!(entity.previous_position(host), Some([2.5, 64.0, 2.5]));
                assert_eq!(entity.previous_rotation(host), Some([0.0, 0.0]));
                assert_eq!(entity.position(host), Some([3.0, 64.0, 2.25]));
                game.tick_remote_entities(lp, true);
                let host = &crate::game::client_side::ClientAtRef {
                    g: &*game,
                    lp: &*lp,
                };
                assert_eq!(entity.previous_position(host), Some([3.0, 64.0, 2.25]));
                assert_eq!(entity.previous_rotation(host), Some([45.0, 20.0]));
                let other = mod_api::EntityRef::new(
                    entity.epoch(),
                    EntityId::new(9_999).unwrap(),
                    Incarnation::ENTITY,
                );
                assert_eq!(other.previous_position(host), None);
                assert_eq!(other.previous_rotation(host), None);
            })
        });
    });
}

/// A zombie's client copy is alive until its synced health (`DATA_HEALTH_ID`) reaches 0.
#[test]
#[ignore = "daily"]
fn a_zombies_client_copy_dies_with_its_synced_health() {
    mod_platform::testing::with_mods(Default::default(), || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let _server = client_with(game, lp, 402, "minecraft:zombie");
                let zombie = game.entity(lp, 402).expect("the tracked zombie");
                let health =
                    |game: &mut ClientGame<'_>, lp: &mut crate::game::ClientTurn, health: f32| {
                        game.handle_packet(
                            lp,
                            C::SetEntityData(play::SetEntityData {
                                id: 402,
                                values: vec![(9, 3, EntityDataValue::Float(health))],
                            }),
                        )
                        .unwrap();
                    };
                let max_health = game.motion.attributes().id("minecraft:max_health").unwrap();
                game.handle_packet(
                    lp,
                    C::UpdateAttributes(play::UpdateAttributes {
                        id: 402,
                        values: vec![play::AttributeSnapshot {
                            attribute: max_health.registry_id(),
                            base: 32.0,
                            modifiers: vec![],
                        }],
                    }),
                )
                .unwrap();
                health(game, lp, 4.0);
                game.tick_remote_entities(lp, true);
                let host = &crate::game::client_side::ClientAtRef {
                    g: &*game,
                    lp: &*lp,
                };
                let living = game
                    .living(lp, zombie)
                    .expect("the tracked zombie is living");
                assert_eq!(living.health(host), Some(4.0));
                assert_eq!(living.max_health(host), Some(32.0));
                assert_eq!(living.alive(host), Some(true));
                assert_eq!(living.is_tamed(host), None);
                assert_eq!(zombie.is_alive(host), Some(true));
                health(game, lp, 0.0);
                game.tick_remote_entities(lp, true);
                let host = &crate::game::client_side::ClientAtRef {
                    g: &*game,
                    lp: &*lp,
                };
                assert_eq!(living.health(host), Some(0.0));
                assert_eq!(living.alive(host), Some(false));
                assert_eq!(zombie.is_alive(host), Some(false));
                let other = mod_api::EntityRef::new(
                    zombie.epoch(),
                    EntityId::new(9_999).unwrap(),
                    Incarnation::ENTITY,
                );
                assert_eq!(other.is_alive(host), None);
                game.handle_packet(
                    lp,
                    C::RemoveEntities(play::RemoveEntities { ids: vec![402] }),
                )
                .unwrap();
                let host = &crate::game::client_side::ClientAtRef { g: game, lp };
                assert_eq!(living.health(host), None);
                assert_eq!(living.max_health(host), None);
                assert_eq!(living.alive(host), None);
            })
        });
    });
}

#[test]
#[ignore = "daily"]
fn tracked_tameable_entities_read_the_synced_tame_bit() {
    use sunrise_protocol::entity_data::serializer::BYTE;
    use sunrise_sim::store::classes_generated::{AbstractHorseC, TamableAnimalC};

    for (kind, slot, bit) in [
        ("minecraft:wolf", TamableAnimalC::DATA_FLAGS_ID.index(), 4),
        ("minecraft:horse", AbstractHorseC::DATA_ID_FLAGS.index(), 2),
    ] {
        mod_platform::testing::with_mods(Default::default(), || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let _server = client_with(game, lp, 403, kind);
                    let entity = game.entity(lp, 403).unwrap();
                    let living = game.living(lp, entity).unwrap();
                    for (flags, expected) in [(bit, true), (0, false)] {
                        game.handle_packet(
                            lp,
                            C::SetEntityData(play::SetEntityData {
                                id: 403,
                                values: vec![(slot, BYTE, EntityDataValue::Byte(flags))],
                            }),
                        )
                        .unwrap();
                        let host = &crate::game::client_side::ClientAtRef {
                            g: &*game,
                            lp: &*lp,
                        };
                        assert_eq!(living.is_tamed(host), Some(expected), "{kind}");
                    }
                });
            });
        });
    }
}
