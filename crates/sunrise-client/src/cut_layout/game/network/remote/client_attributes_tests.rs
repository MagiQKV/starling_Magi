/// After `ClientboundUpdateAttributes`, the local player's `LivingRef`
/// reads its attribute value, base, modifiers and attribute list from the
/// client's own copy of the synced instances. Tracked mobs expose their
/// effective client values.
#[test]
#[ignore = "daily"]
fn update_attributes_answers_the_local_players_living_reads() {
    use crate::game::server_side::native_entity_refs::tests::with_client_game;
    use mod_api::{AttributeOperation, EntityReadError};
    use std::ops::ControlFlow;
    use sunrise_core::geometry::Vec3;
    use sunrise_protocol::{
        buf::Reader,
        connection::Pipe,
        packets::play::{self, Clientbound as C},
    };
    use sunrise_sim::{mobs::Mob, motion::PlayerMotion};

    with_client_game(|game| {
        game.with_here(|game, lp| {
            let (client, _server) = Pipe::pair();
            game.connect_local(lp, client, "attributes-client").unwrap();
            let zombie = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
            lp.common.pl.player.as_mut().unwrap().entity_id = 42;
            let kind = zombie.type_key;
            let mob = Mob::new(zombie, 0.0);
            let bounds = mob.bounds_at(Vec3::ZERO);
            let mob_key = game.admit_object_replica(lp, 60, kind, Vec3::ZERO, [0.0, 0.0], bounds);
            lp.common.lv.bodies.mobs.insert(mob_key, mob);
            let remote = game.client.remote.as_mut().unwrap();
            remote.entity_id = 42;
            remote.logged_in = true;

            let health = "minecraft:max_health";
            let living = game.living(lp, game.entity(lp, 42).unwrap()).unwrap();
            // Before the server says anything, the client's own map holds the
            // type's defaults, as a vanilla client's does before its sync.
            assert_eq!(
                living.attribute_value(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    health
                ),
                Some(20.0)
            );
            assert_eq!(
                living.visit_attribute_modifiers(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    health,
                    &mut |_| panic!("default modifier visited")
                ),
                Ok(ControlFlow::Continue(()))
            );

            let registry_id = game.motion.attributes().id(health).unwrap().registry_id();
            let packet = C::UpdateAttributes(play::UpdateAttributes {
                id: 42,
                values: vec![play::AttributeSnapshot {
                    attribute: registry_id,
                    base: 30.0,
                    modifiers: vec![play::AttributeModifier {
                        id: "test:bonus".into(),
                        amount: 5.0,
                        operation: 0,
                    }],
                }],
            });
            let body = packet.encode();
            let mut reader = Reader::new(&body);
            let id = reader.varint().unwrap();
            game.handle_packet(lp, C::decode(id, reader.rest()).unwrap())
                .unwrap();

            assert_eq!(
                living.attribute_value(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    health
                ),
                Some(35.0)
            );
            assert_eq!(
                living.attribute_base(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    health
                ),
                Some(30.0)
            );
            let mut modifiers = Vec::new();
            assert_eq!(
                living.visit_attribute_modifiers(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    health,
                    &mut |m| {
                        modifiers.push((m.id.to_owned(), m.amount, m.operation));
                        ControlFlow::Continue(())
                    }
                ),
                Ok(ControlFlow::Continue(()))
            );
            assert_eq!(
                modifiers,
                [("test:bonus".to_owned(), 5.0, AttributeOperation::AddValue)]
            );
            assert_eq!(
                living.visit_attributes(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    &mut |name| {
                        if name == health {
                            ControlFlow::Break(())
                        } else {
                            ControlFlow::Continue(())
                        }
                    }
                ),
                Ok(ControlFlow::Break(()))
            );

            // The client has the mob's type default before a snapshot arrives.
            let mob = mod_api::LivingRef::new(game.entity(lp, 60).unwrap());
            assert_eq!(
                mob.attribute_value(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    health
                ),
                Some(20.0)
            );
            assert_eq!(
                mob.attribute_base(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    health
                ),
                None
            );
            assert_eq!(
                mob.visit_attribute_modifiers(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    health,
                    &mut |_| panic!("client mob modifier visited")
                ),
                Err(EntityReadError::Unavailable)
            );
            assert_eq!(
                mob.visit_attributes(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    &mut |_| panic!("client mob attribute visited")
                ),
                Err(EntityReadError::Unavailable)
            );
        });
    });
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
