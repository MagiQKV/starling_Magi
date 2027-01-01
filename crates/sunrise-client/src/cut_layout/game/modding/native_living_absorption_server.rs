#![cfg(test)]

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::{
        bind_local_player, with_game, with_resident_game,
    };
    use mod_api::EntityId;
    use std::sync::Arc;
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::server_side::ServerTurn;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    use sunrise_gameplay_common::game::transactions::TransactionsGameExt;
    use sunrise_sim::mobs::Mob;
    use sunrise_sim::motion::PlayerMotion;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
    };

    /// The live entity `id` names in this level.
    fn entity_key(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
        lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
    }

    /// Admits the absorbing zombie as entity 12 at the origin.
    fn admit_absorbing_zombie(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut ServerTurn,
    ) {
        let zombie = absorbing_zombie(game);
        let base = EntityBase::new(
            EntityId::new(12).unwrap(),
            zombie.kind.type_key,
            [0, 0, 0, 12],
            Vec3::ZERO,
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(lp, base, ColdBase::new(), zombie);
    }

    /// A zombie whose `minecraft:max_absorption` is 4.
    fn absorbing_zombie(game: &sunrise_gameplay::game::ServerGame<'_>) -> Mob {
        let mut kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let kind_mut = Arc::make_mut(&mut kind);
        let mut attributes = (*kind_mut.attributes).clone();
        attributes.insert("minecraft:max_absorption".into(), 4.0);
        let catalog = kind_mut.attribute_bounds.catalog().unwrap().clone();
        kind_mut.take_attribute_row(Arc::new(attributes), &catalog);
        Mob::new(kind, 0.0)
    }

    #[test]
    #[ignore = "daily"]
    fn a_players_absorption_is_cut_to_zero_and_max_absorption_and_synced() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let mut player = PlayerMotion::new(game.motion, Vec3::ZERO);
                player
                    .set_modifier(
                        "minecraft:max_absorption",
                        "test:absorption",
                        10.0,
                        "add_value",
                        true,
                    )
                    .unwrap();
                lp.common.pl.player.set_live(player);
                bind_local_player(game, lp, 20, 123);
                let living = game.living(lp, game.entity(lp, 20).unwrap()).unwrap();
                assert_eq!(
                    living.absorption(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(0.0)
                );
                let events = lp.common.pl.player.as_ref().unwrap().events.len();
                assert!(living.set_absorption(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    8.0
                ));
                assert_eq!(
                    living.absorption(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(8.0)
                );
                assert_eq!(
                    lp.common.pl.player.as_ref().unwrap().health.absorption(),
                    8.0
                );
                assert!(
                    lp.common.pl.player.as_ref().unwrap().events.len() > events,
                    "the new amount is queued for the client and the trackers"
                );
                assert!(living.set_absorption(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    20.0
                ));
                assert_eq!(
                    living.absorption(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(10.0)
                );
                assert!(living.set_absorption(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    -1.0
                ));
                assert_eq!(
                    living.absorption(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(0.0)
                );
                assert!(living.set_absorption(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    6.0
                ));
                assert!(!living.set_absorption(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    f32::NAN
                ));
                assert!(!living.set_absorption(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    f32::INFINITY
                ));
                assert_eq!(
                    living.absorption(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(6.0)
                );
                assert_eq!(
                    lp.common.pl.player.as_ref().unwrap().health.absorption(),
                    6.0
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_mobs_absorption_takes_a_hit_before_its_health() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                admit_absorbing_zombie(game, lp);
                let living = game.living(lp, game.entity(lp, 12).unwrap()).unwrap();
                let full = living
                    .health(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp })
                    .unwrap();
                assert!(living.set_absorption(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    9.0
                ));
                assert_eq!(
                    living.absorption(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(4.0)
                );
                assert!(living.set_absorption(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    -2.0
                ));
                assert_eq!(
                    living.absorption(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(0.0)
                );
                assert!(!living.set_absorption(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    f32::NAN
                ));
                assert_eq!(
                    living.absorption(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(0.0)
                );
                assert!(living.set_absorption(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    4.0
                ));
                // Magic damage skips armor: the 3 hearts of the hit come out of the 4.
                let victim = game.entity(lp, 12).unwrap();
                assert_eq!(
                    victim.hurt(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        "minecraft:magic",
                        3.0,
                        None,
                        None
                    ),
                    Some(true)
                );
                assert_eq!(
                    living.absorption(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(1.0)
                );
                assert_eq!(
                    living.health(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(full)
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_mobs_set_absorption_survives_a_save_and_reload() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                admit_absorbing_zombie(game, lp);
                let living = game.living(lp, game.entity(lp, 12).unwrap()).unwrap();
                assert!(living.set_absorption(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    3.0
                ));
                let key = entity_key(lp, 12).unwrap();
                let saved = sunrise_sim::entity_nbt::mob_to_nbt(
                    lp.common.lv.bodies.mobs.get(key).unwrap(),
                    lp.common.lv.store.base(key).unwrap(),
                    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key).unwrap(),
                    None,
                    None,
                    |_| None,
                    &Default::default(),
                );
                let (_, loaded, _) =
                    sunrise_sim::entity_nbt::mob_from_nbt(&saved, game.res.mob_types(), 13, None)
                        .unwrap();
                assert_eq!(loaded.absorption, 3.0);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn an_aborted_transaction_restores_the_absorption_of_a_player_and_a_mob() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let mut player = PlayerMotion::new(game.motion, Vec3::ZERO);
                player
                    .set_modifier(
                        "minecraft:max_absorption",
                        "test:absorption",
                        10.0,
                        "add_value",
                        true,
                    )
                    .unwrap();
                lp.common.pl.player.set_live(player);
                bind_local_player(game, lp, 20, 123);
                admit_absorbing_zombie(game, lp);
                let mob_key = entity_key(lp, 12).unwrap();
                let rest = lp.common.lv.store.level_at_rest().unwrap();
                lp.common.lv.store.ack_sync(
                    &rest,
                    mob_key,
                    sunrise_sim::store::entity_store::SyncBits::NEEDS,
                );
                let player = game.living(lp, game.entity(lp, 20).unwrap()).unwrap();
                let mob = game.living(lp, game.entity(lp, 12).unwrap()).unwrap();
                assert!(player.set_absorption(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    5.0
                ));
                assert!(mob.set_absorption(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    2.0
                ));
                let events = lp.common.pl.player.as_ref().unwrap().events.len();
                let mob_key = entity_key(lp, 12).unwrap();
                let rest = lp.common.lv.store.level_at_rest().unwrap();
                lp.common.lv.store.ack_sync(
                    &rest,
                    mob_key,
                    sunrise_sim::store::entity_store::SyncBits::NEEDS,
                );
                game.storage_scope(lp, |game, lp, _| {
                    assert!(player.set_absorption(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        9.0
                    ));
                    assert!(mob.set_absorption(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        4.0
                    ));
                    ((), false)
                });
                assert_eq!(
                    player.absorption(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(5.0)
                );
                assert_eq!(
                    mob.absorption(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(2.0)
                );
                assert_eq!(lp.common.pl.player.as_ref().unwrap().events.len(), events);
                assert!(
                    !lp.common
                        .lv
                        .store
                        .sync(entity_key(lp, 12).unwrap())
                        .is_some_and(|bits| {
                            bits.contains(sunrise_sim::store::entity_store::SyncBits::NEEDS)
                        })
                );
                game.storage_scope(lp, |game, lp, _| {
                    assert!(player.set_absorption(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        9.0
                    ));
                    assert!(mob.set_absorption(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        4.0
                    ));
                    ((), true)
                });
                assert_eq!(
                    player.absorption(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(9.0)
                );
                assert_eq!(
                    mob.absorption(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(4.0)
                );
                assert!(
                    lp.common
                        .lv
                        .store
                        .sync(entity_key(lp, 12).unwrap())
                        .is_some_and(|bits| {
                            bits.contains(sunrise_sim::store::entity_store::SyncBits::NEEDS)
                        })
                );
            });
        });
    }
}
