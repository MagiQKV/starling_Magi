#![cfg(test)]
use mod_api::EntityRef;
use mod_api::MerchantRef;
use sunrise_sim::merchant::Trader;
#[cfg(test)]
pub(crate) mod tests {

    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    use sunrise_gameplay_common::game::server_side::native_merchant_refs::tests::offer;
    use sunrise_gameplay_common::game::tables::GameItems;

    use sunrise_gameplay::game::server_side::native_merchant_refs::tests::spawn;

    use sunrise_gameplay_common::game::api_values::{StackReadError, TryIntoApi, TryIntoEngine};

    use super::super::native_entity_refs::tests::with_game;

    use super::*;

    use mod_api::{EntityId, Incarnation, WorldEpoch};
    use sunrise_gameplay::game::server_side::ServerTurn;

    use sunrise_core::geometry::Vec3;

    use sunrise_items::items::ItemStack;

    use sunrise_sim::{merchant::ItemCost, mobs::Mob};

    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
    };

    /// The live entity `id` names in this level.
    fn entity_key(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
        lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
    }

    #[test]
    #[ignore = "daily"]
    fn unresolved_profession_preserves_offers_but_cannot_trade_them() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                let villager = spawn(game, lp, 40, "minecraft:villager");
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(entity_key(lp, 40).unwrap())
                    .unwrap()
                    .extra
                    .profession =
                    sunrise_sim::mobs::villager::ProfessionState::from_id("example:engineer");
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(entity_key(lp, 40).unwrap())
                    .unwrap()
                    .extra
                    .trade = Some(Box::new(Trader {
                    offers: vec![offer("minecraft:wheat", "minecraft:emerald")],
                    ..Trader::default()
                }));
                assert_eq!(
                    villager.offers(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(Vec::new())
                );
                assert!(!villager.set_profession(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    "minecraft:farmer"
                ));
                let trader = entity_key(lp, 40).unwrap();
                assert!(game.interact_trader(lp, trader, "minecraft:air").unwrap());
                assert!(lp.common.pl.station.is_none());
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 40).unwrap())
                        .unwrap()
                        .extra
                        .trade
                        .as_ref()
                        .unwrap()
                        .offers
                        .len(),
                    1
                );
                assert_eq!(
                    villager
                        .profession(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .as_deref(),
                    Some("example:engineer")
                );
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn merchant_handles_edit_offers_and_villager_data() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                let villager = spawn(game, lp, 40, "minecraft:villager");
                let trader = spawn(game, lp, 41, "minecraft:wandering_trader");
                let zombie = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let zombie = Mob::new(zombie, 0.0);
                let base = EntityBase::new(
                    EntityId::new(42).unwrap(),
                    zombie.kind.type_key,
                    [0, 0, 0, 42],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, base, ColdBase::new(), zombie);
                assert!(game.merchant(lp, game.entity(lp, 42).unwrap()).is_none());

                // Nothing is rolled yet; reading and a refused write draw nothing.
                assert_eq!(
                    villager.offers(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(Vec::new())
                );
                assert!(!villager.remove_offer(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    0
                ));
                assert_eq!(
                    villager.set_offer(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        0,
                        offer("minecraft:wheat", "minecraft:emerald")
                            .try_into_api()
                            .unwrap()
                    ),
                    Ok(false)
                );
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 40).unwrap())
                        .unwrap()
                        .extra
                        .trade
                        .as_ref()
                        .is_none_or(|t| t.unset)
                );

                // A wandering trader has offers but no villager data.
                assert_eq!(
                    trader.add_offer(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        offer("minecraft:emerald", "minecraft:diamond")
                            .try_into_api()
                            .unwrap()
                    ),
                    Ok(true)
                );
                assert!(
                    trader
                        .offers(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .unwrap()
                        .len()
                        > 1
                );
                assert_eq!(
                    trader.profession(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert!(!trader.set_level(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    2
                ));
                assert!(!trader.set_xp(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    5
                ));
                assert_eq!(
                    trader.villager_type(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );

                // Put in known offers, as a rolled villager has them.
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(entity_key(lp, 40).unwrap())
                    .unwrap()
                    .extra
                    .trade = Some(Box::new(Trader {
                    offers: vec![
                        offer("minecraft:wheat", "minecraft:emerald"),
                        offer("minecraft:coal", "minecraft:emerald"),
                    ],
                    ..Trader::default()
                }));
                let mut changed = offer("minecraft:carrot", "minecraft:diamond");
                changed.uses = 5;
                assert_eq!(
                    villager.set_offer(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        1,
                        changed.try_into_api().unwrap()
                    ),
                    Ok(true)
                );
                assert_eq!(
                    villager
                        .offers(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .unwrap()[1],
                    changed.try_into_api().unwrap()
                );
                assert_eq!(
                    villager.set_offer(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        2,
                        changed.try_into_api().unwrap()
                    ),
                    Ok(false)
                );
                // Empty and unknown engine stacks are refused before an API offer exists.
                let mut bad = changed.clone();
                bad.result.count = 0;
                assert_eq!(bad.try_into_api(), Err(StackReadError::Empty));
                for (a, b, r) in [
                    ("minecraft:not_an_item", None, "minecraft:emerald"),
                    (
                        "minecraft:wheat",
                        Some("minecraft:not_an_item"),
                        "minecraft:emerald",
                    ),
                    ("minecraft:wheat", None, "minecraft:not_an_item"),
                ] {
                    let mut bad = changed.clone();
                    bad.base_cost_a.stack = ItemStack::new(a, 1);
                    bad.cost_b = b.map(|b| ItemCost {
                        stack: ItemStack::new(b, 1),
                    });
                    bad.result = ItemStack::new(r, 1);
                    assert_eq!(bad.try_into_api(), Err(StackReadError::UnknownItem));
                }
                assert_eq!(
                    villager.add_offer(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        changed.try_into_api().unwrap()
                    ),
                    Ok(true)
                );
                assert_eq!(
                    villager
                        .offers(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .unwrap()
                        .len(),
                    3
                );
                assert!(villager.remove_offer(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    0
                ));
                assert!(!villager.remove_offer(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    5
                ));
                assert_eq!(
                    villager
                        .offers(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .unwrap(),
                    vec![changed.clone(), changed].try_into_api().unwrap()
                );
                assert_eq!(
                    villager.trading_player(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );

                assert_eq!(
                    villager
                        .profession(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .as_deref(),
                    Some("minecraft:none")
                );
                assert!(!villager.set_profession(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    "minecraft:wizard"
                ));
                assert!(!villager.set_profession(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    "farmer_x"
                ));
                assert!(villager.set_profession(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    "minecraft:farmer"
                ));
                assert_eq!(
                    villager
                        .profession(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .as_deref(),
                    Some("minecraft:farmer")
                );
                // A new profession forgets the offers; the same one keeps them.
                assert_eq!(
                    villager.offers(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(Vec::new())
                );
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(entity_key(lp, 40).unwrap())
                    .unwrap()
                    .extra
                    .trade
                    .as_mut()
                    .unwrap()
                    .unset = false;
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(entity_key(lp, 40).unwrap())
                    .unwrap()
                    .extra
                    .trade
                    .as_mut()
                    .unwrap()
                    .offers = vec![offer("minecraft:wheat", "minecraft:emerald")];
                assert!(villager.set_profession(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    "minecraft:farmer"
                ));
                assert_eq!(
                    villager
                        .offers(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .unwrap()
                        .len(),
                    1
                );

                assert_eq!(
                    villager.level(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(1)
                );
                assert!(villager.set_level(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    4
                ));
                assert_eq!(
                    villager.level(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(4)
                );
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 40).unwrap())
                        .unwrap()
                        .extra
                        .villager_level,
                    4
                );
                assert!(villager.set_level(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    123456
                ));
                assert_eq!(
                    villager.level(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(123456)
                );
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 40).unwrap())
                        .unwrap()
                        .extra
                        .villager_level,
                    123456
                );
                // Vanilla: `Math.max(1, level)`, no upper limit.
                assert!(villager.set_level(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    0
                ));
                assert_eq!(
                    villager.level(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(1)
                );
                assert!(villager.set_level(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    6
                ));
                assert_eq!(
                    villager.level(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(6)
                );
                assert!(villager.set_level(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    1000
                ));
                assert_eq!(
                    villager.level(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(1000)
                );
                assert!(villager.set_level(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    4
                ));
                assert_eq!(
                    villager
                        .villager_type(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .as_deref(),
                    Some("minecraft:plains")
                );
                assert!(villager.set_villager_type(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    "minecraft:desert"
                ));
                assert_eq!(
                    villager
                        .villager_type(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .as_deref(),
                    Some("minecraft:desert")
                );
                assert!(!villager.set_villager_type(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    "minecraft:mars"
                ));
                assert_eq!(
                    villager.xp(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(0)
                );
                assert!(villager.set_xp(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    80
                ));
                assert_eq!(
                    villager.xp(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(80)
                );
                assert!(villager.set_xp(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    -1
                ));
                assert_eq!(
                    villager.xp(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(-1)
                );
                assert_eq!(
                    villager
                        .offers(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .unwrap()
                        .len(),
                    1
                );

                // Saved with the entity (`Offers`) and read back unchanged.
                let saved = villager
                    .offers(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp })
                    .unwrap()
                    .try_into_engine(game.items())
                    .unwrap();
                let tag = sunrise_sim::entity_nbt::offers_to_nbt(&saved, &Default::default());
                assert_eq!(sunrise_sim::entity_nbt::offers_from_nbt(&tag), saved);

                let stale = MerchantRef::new(EntityRef::new(
                    WorldEpoch::new(villager.entity().epoch().get() + 1),
                    villager.entity().id(),
                    Incarnation::ENTITY,
                ));
                assert_eq!(
                    stale.offers(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert!(!stale.set_xp(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    1
                ));
                assert_eq!(
                    stale.add_offer(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        offer("minecraft:wheat", "minecraft:emerald")
                            .try_into_api()
                            .unwrap()
                    ),
                    Ok(false)
                );
                let taken = std::mem::take(&mut lp.common.lv.bodies.mobs);
                assert_eq!(
                    villager.level(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                lp.common.lv.bodies.mobs = taken;
            });
        });
    }
}
