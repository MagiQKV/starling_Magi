#![cfg(test)]
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use mod_api::{self, EntityId, ServerHost};
    use std::sync::Arc;
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::native_entity_refs::tests::collect_entities_in;
    use sunrise_gameplay_common::game::lightning_common::Bolt;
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
        lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
    }

    fn live_mob(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<&Mob> {
        lp.common.lv.bodies.mobs.get(entity_key(lp, id)?)
    }

    fn mount_id(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<u32> {
        use sunrise_sim::store::occupant::ServerOccupant;
        let store = &lp.common.lv.store;
        let vehicle = store
            .riding()
            .vehicle_of(ServerOccupant::Entity(entity_key(lp, id)?))?;
        store.base(vehicle.entity_key()?).map(|base| base.id.get())
    }

    #[test]
    #[ignore = "daily"]
    fn conversion_post_reads_original_and_lightning_outcome() {
        use super::super::native_entity_refs::tests::with_game;
        use mod_api::{
            EntityJoinLevelEvent, EquipmentSlot, Flow, Hooks, LivingConversionPostEvent,
            LivingConversionPreEvent,
        };
        use mod_platform::__private::install;
        use std::sync::{
            Mutex,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        };
        use sunrise_gameplay_common::game::test_fixtures::fixture_resident_column;

        #[derive(Debug)]
        struct SeenConversion {
            old: Option<String>,
            outcome: Option<String>,
            weapon: Option<String>,
            mushrooms: usize,
        }
        struct Observer {
            seen: Arc<Mutex<Vec<SeenConversion>>>,
            pre: Arc<AtomicUsize>,
            cancel_cow: Arc<AtomicBool>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for Observer {
            fn living_conversion_pre(
                &self,
                _: &mut dyn ServerHost,
                _: &mut LivingConversionPreEvent<'_>,
            ) -> Flow {
                self.pre.fetch_add(1, Ordering::SeqCst);
                Flow::Continue
            }
            fn entity_join_level(
                &self,
                _: &mut dyn ServerHost,
                event: &mut EntityJoinLevelEvent<'_>,
            ) -> Flow {
                if event.kind == "minecraft:cow" && self.cancel_cow.load(Ordering::SeqCst) {
                    Flow::Cancel
                } else {
                    Flow::Continue
                }
            }
            fn living_conversion_post(
                &self,
                host: &mut dyn ServerHost,
                event: &mut LivingConversionPostEvent<'_>,
            ) {
                let old = host
                    .entity(event.entity)
                    .and_then(|entity| entity.kind(host)?.id(host))
                    .map(|name| name.as_str().to_owned());
                let outcome = host.entity(event.converted);
                let weapon = outcome
                    .and_then(|entity| host.living(entity))
                    .and_then(|living| {
                        living.with_equipment(host, EquipmentSlot::MainHand, |stack| {
                            mod_api::__private::item_key_id(stack.item())
                                .unwrap()
                                .to_string()
                        })
                    });
                let mushrooms = host
                    .level("minecraft:overworld")
                    .and_then(|level| {
                        collect_entities_in(host, level, [-10.0, 60.0, -10.0], [20.0, 70.0, 20.0])
                            .ok()
                    })
                    .unwrap()
                    .into_iter()
                    .filter_map(|entity| host.item_entity(entity))
                    .filter(|item| {
                        item.with_stack(host, |stack| {
                            mod_api::__private::item_key_id(stack.item())
                                .unwrap()
                                .ends_with("mushroom")
                        }) == Some(true)
                    })
                    .count();
                self.seen.lock().unwrap().push(SeenConversion {
                    old,
                    outcome: outcome
                        .and_then(|entity| entity.kind(host)?.id(host))
                        .map(|name| name.as_str().to_owned()),
                    weapon,
                    mushrooms,
                });
            }
        }
        let seen = Arc::new(Mutex::new(Vec::new()));
        let pre = Arc::new(AtomicUsize::new(0));
        let cancel_cow = Arc::new(AtomicBool::new(false));
        let mods: mod_api::Mods = Arc::from([mod_api::ModEntry::new(
            "lightning-observer",
            Box::new(Observer {
                seen: seen.clone(),
                pre: pre.clone(),
                cancel_cow: cancel_cow.clone(),
            }),
        )]);
        install(mods);
        with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                fixture_resident_column(&mut lp.common.lv.world, (6, 6));
                let piglin_type = game
                    .res
                    .mob_types()
                    .get("minecraft:piglin")
                    .unwrap()
                    .clone();
                let old = Mob::new(piglin_type, 0.0);
                let old_base = EntityBase::new(
                    EntityId::new(900).unwrap(),
                    old.kind.type_key,
                    [0, 0, 0, 900],
                    Vec3::new(100.0, 64.0, 100.0),
                    DEFAULT_MAX_AIR,
                );
                let old_key = game.admit_new_mob(lp, old_base, ColdBase::new(), old.clone());
                let converted = game
                    .convert_to(
                        lp,
                        old_key,
                        &old,
                        "minecraft:zombified_piglin",
                        sunrise_sim::mobs::conversion::Params::KEEP_ALL,
                        false,
                        |_, _lp, _| {},
                    )
                    .unwrap();
                assert!(game.entity(lp, 900).is_none());
                assert!(
                    live_mob(lp, converted)
                        .unwrap()
                        .has_effect("minecraft:nausea")
                );

                let pig_type = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                let pig = Mob::new(pig_type.clone(), 0.0);
                let pig_base = EntityBase::new(
                    EntityId::new(901).unwrap(),
                    pig.kind.type_key,
                    [0, 0, 0, 901],
                    Vec3::new(0.0, 64.0, 0.0),
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, pig_base, ColdBase::new(), pig);
                game.ui.difficulty = 2;
                let mut bolt = Bolt::struck_at();
                game.thunder_hit(lp, 0, [0.0, 64.0, 0.0], &mut bolt);
                assert!(game.entity(lp, 901).is_none());
                let mushroom_type = game
                    .res
                    .mob_types()
                    .get("minecraft:mooshroom")
                    .unwrap()
                    .clone();
                for (id, x, player) in [(902, 5, true), (903, 10, false)] {
                    let mushroom = Mob::new(mushroom_type.clone(), 0.0);
                    let base = EntityBase::new(
                        EntityId::new(id).unwrap(),
                        mushroom.kind.type_key,
                        [0, 0, 0, id as i32],
                        Vec3::new(f64::from(x) + 0.5, 64.0, 0.5),
                        DEFAULT_MAX_AIR,
                    );
                    game.admit_new_mob(lp, base, ColdBase::new(), mushroom);
                    if player {
                        lp.common.pl.inventory[lp.common.pl.selected] =
                            Some(sunrise_items::items::ItemStack::new("minecraft:shears", 1));
                        assert!(
                            game.interact_mob(
                                lp,
                                Some(sunrise_gameplay_common::game::InteractTarget {
                                    id: id as i32,
                                    location: [0.0; 3]
                                })
                            )
                            .unwrap()
                        );
                    } else {
                        let shears = sunrise_client::items::ItemStack::new("minecraft:shears", 1);
                        assert!(game.shear_entity(lp, (x, 64, 0), &shears).unwrap());
                    }
                }
                assert_eq!(pre.load(Ordering::SeqCst), 4);
                {
                    let seen = seen.lock().unwrap();
                    assert_eq!(seen.len(), 4);
                    assert_eq!(seen[2].mushrooms, 5);
                    assert_eq!(seen[3].mushrooms, 10);
                }
                cancel_cow.store(true, Ordering::SeqCst);
                let old = Mob::new(mushroom_type, 0.0);
                let old_base = EntityBase::new(
                    EntityId::new(904).unwrap(),
                    old.kind.type_key,
                    [0, 0, 0, 904],
                    Vec3::new(15.0, 64.0, 0.0),
                    DEFAULT_MAX_AIR,
                );
                let old_key = game.admit_new_mob(lp, old_base, ColdBase::new(), old.clone());
                let rider = Mob::new(pig_type, 0.0);
                let rider_base = EntityBase::new(
                    EntityId::new(905).unwrap(),
                    rider.kind.type_key,
                    [0, 0, 0, 905],
                    Vec3::new(15.0, 64.0, 0.0),
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, rider_base, ColdBase::new(), rider);
                assert!(game.try_mount_mob(lp, 905, 904));
                assert!(
                    game.convert_to(
                        lp,
                        old_key,
                        &old,
                        "minecraft:cow",
                        sunrise_sim::mobs::conversion::Params::KEEP_ALL,
                        false,
                        |_, _lp, _| {}
                    )
                    .is_none()
                );
                assert_eq!(mount_id(lp, 905), Some(904));
                assert!(
                    lp.common
                        .lv
                        .store
                        .base(entity_key(lp, 904).unwrap())
                        .is_some_and(|base| !base.is_removed())
                );
                let seen = seen.lock().unwrap();
                assert_eq!(seen.len(), 4);
                assert_eq!(seen[0].old.as_deref(), Some("minecraft:piglin"));
                assert_eq!(
                    seen[0].outcome.as_deref(),
                    Some("minecraft:zombified_piglin")
                );
                assert_eq!(seen[1].old.as_deref(), Some("minecraft:pig"));
                assert_eq!(
                    seen[1].outcome.as_deref(),
                    Some("minecraft:zombified_piglin")
                );
                assert!(matches!(
                    seen[1].weapon.as_deref(),
                    Some("minecraft:golden_sword" | "minecraft:golden_spear")
                ));
            });
        });
    }
}
