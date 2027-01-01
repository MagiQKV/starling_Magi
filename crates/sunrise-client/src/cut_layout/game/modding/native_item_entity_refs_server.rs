#![cfg(test)]
use mod_api::EntityRef;
use mod_api::ItemEntityRef;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_items::items::ItemStack;
use sunrise_sim::lan::playerdata::uuid_ints;

use sunrise_gameplay_common::game::native_item_entity_refs::NativeItemEntityRefsGameExt1 as _;

#[cfg(test)]
pub(crate) mod tests {
    use super::super::native_entity_refs::tests::with_game;
    use super::*;
    use mod_api::{EntityId, HostTransaction, Incarnation, WorldEpoch};
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::server_side::ServerTurn;
    use sunrise_gameplay_common::game::api_values::test_snapshot;
    use sunrise_gameplay_common::game::test_fixtures::fixture_resident_column;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
    };
    use sunrise_sim::{
        entities::{ArmorStand, ItemEntity},
        mobs::Mob,
    };

    fn item_key(lp: &ServerTurn) -> EntityKey {
        lp.common
            .lv
            .bodies
            .items
            .iter()
            .next()
            .map(|(key, _)| key)
            .unwrap()
    }

    fn body(lp: &ServerTurn) -> &ItemEntity {
        lp.common.lv.bodies.items.get(item_key(lp)).unwrap()
    }

    fn body_mut(lp: &mut ServerTurn) -> &mut ItemEntity {
        let key = item_key(lp);
        lp.common.lv.bodies.items.get_mut(key).unwrap()
    }

    #[test]
    #[ignore = "daily"]
    fn item_handles_preserve_stacks_and_distinguish_target_from_thrower() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                game.options.dedicated = Some(Vec::new());
                let mut stack = ItemStack {
                    item: "minecraft:diamond_pickaxe".into(),
                    count: 1,
                    damage: 17,
                    extra: None,
                };
                stack.data_mut().custom_name =
                    Some(sunrise_core::nbt::Tag::String("Named pick".into()));
                game.spawn_item(lp, stack.clone(), [0.0; 3], [0.0; 3], 0);
                let id = lp.common.lv.store.base(item_key(lp)).unwrap().id.get();
                let entity = game.entity(lp, id).unwrap();
                let item = game.item_entity(lp, entity).unwrap();
                assert_eq!(item.entity(), entity);
                let at = sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp };
                assert_eq!(
                    item.with_stack(&at, |read| (
                        read.item().id(&at),
                        read.count(),
                        read.damage()
                    )),
                    Some((Some("minecraft:diamond_pickaxe"), 1, 17))
                );
                let mut changed = stack;
                changed.damage = 21;
                let changed = test_snapshot(&changed);
                assert_eq!(
                    item.set_stack(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Some(changed.clone())
                    ),
                    Ok(true)
                );
                assert_eq!(
                    item.with_stack(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        |stack| stack.project()
                    )
                    .flatten(),
                    Some(changed.clone())
                );
                assert!(item.set_pickup_delay(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    -7
                ));
                assert_eq!(
                    item.pickup_delay(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(-7)
                );
                assert!(item.set_default_pickup_delay(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                ));
                assert_eq!(
                    item.pickup_delay(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(10)
                );
                assert!(item.set_never_pickup(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                ));
                assert_eq!(body(lp).pickup_delay, ItemEntity::INFINITE_PICKUP_DELAY);
                assert_eq!(
                    item.pickup_delay(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(ItemEntity::INFINITE_PICKUP_DELAY)
                );
                assert!(item.set_no_pickup_delay(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                ));
                assert_eq!(
                    item.pickup_delay(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(0)
                );
                body_mut(lp).age = ItemEntity::INFINITE_LIFETIME;
                assert_eq!(
                    item.age(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(ItemEntity::INFINITE_LIFETIME)
                );
                let target = 0x12345678_9abcdef0_10203040_50607080_u128;
                assert!(item.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(target)
                ));
                assert_eq!(
                    item.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(target)
                );
                assert_eq!(
                    item.owner(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let zombie = Mob::new(kind, 0.0);
                let base = EntityBase::new(
                    EntityId::new(99).unwrap(),
                    zombie.kind.type_key,
                    [0, 0, 0, 99],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, base, ColdBase::new(), zombie);
                let thrower = game.entity(lp, 99).unwrap();
                body_mut(lp).thrower = Some(uuid_ints(game.entity_uuid(lp, thrower).unwrap()));
                assert_eq!(
                    item.owner(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(thrower)
                );
                assert_eq!(
                    item.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(target)
                );
                assert!(item.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    None
                ));
                assert_eq!(
                    item.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                let stand_base = EntityBase::new(
                    EntityId::new(100).unwrap(),
                    mod_api::__private::entity_types::ARMOR_STAND,
                    [0, 0, 0, 100],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_armor_stand(
                    lp,
                    stand_base,
                    ColdBase::new(),
                    ArmorStand::new(Vec3::ZERO, 0.0),
                );
                assert!(
                    game.item_entity(lp, game.entity(lp, 100).unwrap())
                        .is_none()
                );
                let stale = ItemEntityRef::new(EntityRef::new(
                    WorldEpoch::new(entity.epoch().get() + 1),
                    entity.id(),
                    Incarnation::ENTITY,
                ));
                assert_eq!(
                    stale.age(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert!(
                    stale
                        .with_stack(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            |_| ()
                        )
                        .is_none()
                );
                assert!(!stale.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(target)
                ));
                let mut empty = item
                    .with_stack(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        |stack| stack.project(),
                    )
                    .flatten()
                    .unwrap();
                assert_eq!(empty.set_count(0), Err(mod_api::StackError::Empty));
                // An empty stack stays resident until the next item tick.
                let air = test_snapshot(&ItemStack::new("minecraft:air", 1));
                assert_eq!(
                    item.set_stack(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Some(air)
                    ),
                    Ok(true)
                );
                assert_eq!(lp.common.lv.bodies.items.iter().len(), 1);
                assert_eq!(body(lp).stack.count, 0);
                assert_eq!(&*body(lp).stack.item, "minecraft:air");
                assert!(
                    item.with_stack(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        |_| ()
                    )
                    .is_none()
                );
                // Aborting the transaction restores the prior stack.
                assert_eq!(
                    item.set_stack(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Some(changed.clone())
                    ),
                    Ok(true)
                );
                assert_eq!(
                    item.with_stack(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        |stack| stack.damage()
                    ),
                    Some(21)
                );
                let host: &mut dyn mod_api::ServerHost =
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
                let _ = host.transaction(|host, _tx| {
                    assert_eq!(item.set_stack(host, None), Ok(true));
                    assert!(item.with_stack(host, |_| ()).is_none());
                    Err::<(), ()>(())
                });
                assert_eq!(
                    item.with_stack(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        |stack| stack.damage()
                    ),
                    Some(21)
                );
                assert!(item.set_no_pickup_delay(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                ));
                // Committing an empty stack leaves the item resident until its next tick discards it.
                assert_eq!(
                    item.set_stack(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        None
                    ),
                    Ok(true)
                );
                assert_eq!(lp.common.lv.bodies.items.iter().len(), 1);
                game.server.ticked_entities_through = u32::MAX;
                let key = item_key(lp);
                game.tick_item_body(lp, key).unwrap();
                assert!(
                    lp.common.lv.bodies.items.iter().next().is_none(),
                    "normal ItemEntity.tick discards an item entity holding an empty stack"
                );
            });
        });
    }
}
