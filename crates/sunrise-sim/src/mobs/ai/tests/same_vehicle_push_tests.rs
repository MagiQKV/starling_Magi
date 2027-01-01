use super::*;
use crate::mobs::world::with_prepared_test_world;

#[test]
#[ignore = "daily"]
fn zombie_horse_sunburn_checks_body_not_head() {
    with_prepared_test_world(&[], |world, types| {
        let mut world = world.clone();
        world.monsters_burn = true;
        let mut horse = Mob::new(
            std::sync::Arc::new(types.types["minecraft:zombie_horse"].clone()),
            0.0,
        );
        let mut horse_base = crate::mobs::living::test_base(&horse, 1, Vec3::ZERO);
        let mut horse_synced = MobSyncedWork::for_mob(&horse, None);
        horse.extra.set_slot_id(
            sunrise_items::equipment::HEAD,
            Some("minecraft:iron_helmet".into()),
        );
        let mut events = Vec::new();
        for _ in 0..1000 {
            burn_undead(
                &mut horse,
                &mut horse_base,
                &mut horse_synced,
                &world,
                &mut events,
            );
        }
        assert!(horse_base.fire_ticks > 0);
        assert!(events.is_empty());
        horse_base.fire_ticks = 0;
        horse
            .extra
            .set_body(Some("minecraft:leather_horse_armor".into()));
        for _ in 0..1000 {
            burn_undead(
                &mut horse,
                &mut horse_base,
                &mut horse_synced,
                &world,
                &mut events,
            );
        }
        assert_eq!(horse_base.fire_ticks, 0);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, MobEvent::SunProtectionWear { .. }))
        );
    });
}

#[test]
#[ignore = "daily"]
fn leather_body_armor_prevents_freezing() {
    with_prepared_test_world(&[], |w, types| {
        let mut horse = Mob::new(
            std::sync::Arc::new(types.types["minecraft:horse"].clone()),
            0.0,
        );
        assert!(can_freeze(&horse, w));
        horse
            .extra
            .set_body(Some("minecraft:leather_horse_armor".into()));
        assert!(!can_freeze(&horse, w));
        horse
            .extra
            .set_body(Some("minecraft:iron_horse_armor".into()));
        assert!(can_freeze(&horse, w));
    });
}

/// What a mob holds and wears, by `EquipmentSlot`: the hand's item, the worn armour's stack (a dyed piece keeps its colour), a horse's armour in the body slot and its saddle, and nothing else.
#[test]
#[ignore = "daily"]
fn a_mobs_equipment_is_listed_by_slot() {
    with_prepared_test_world(&[], |_, types| {
        let mob = |name: &str| {
            let m = Mob::new(std::sync::Arc::new(types.types[name].clone()), 0.0);
            let base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.5, 64.0, 0.5));
            let synced = MobSyncedWork::for_mob(&m, None);
            (m, base, synced)
        };
        let (mut zombie, _, _) = mob("minecraft:zombie");
        assert!(zombie.equipment_stacks().iter().all(Option::is_none));
        zombie
            .extra
            .set_main_hand(Some(std::sync::Arc::from("minecraft:iron_sword")));
        zombie.extra.set_slot_id(
            sunrise_items::equipment::FEET,
            Some(std::sync::Arc::from("minecraft:iron_boots")),
        );
        let worn = zombie.equipment_stacks();
        assert_eq!(
            worn[0].as_ref().unwrap().item.as_ref(),
            "minecraft:iron_sword"
        );
        assert_eq!(
            worn[2].as_ref().unwrap().item.as_ref(),
            "minecraft:iron_boots"
        );
        assert_eq!(worn.iter().flatten().count(), 2);
        let (mut horse, _, _) = mob("minecraft:horse");
        horse
            .extra
            .set_body(Some(std::sync::Arc::from("minecraft:iron_horse_armor")));
        horse.set_saddle(Some(crate::items::ItemStack::new("minecraft:saddle", 1)));
        let gear = horse.equipment_stacks();
        assert_eq!(
            gear[6].as_ref().unwrap().item.as_ref(),
            "minecraft:iron_horse_armor"
        );
        assert_eq!(gear[7].as_ref().unwrap().item.as_ref(), "minecraft:saddle");
        assert!(gear[5].is_none());
    });
}

/// `Entity.push(Entity)` returns at once for `isPassengerOfSameVehicle` (the same `getRootVehicle`): a camel and the husk on its back, seated half a block toward its front and so inside its box, never push each other (#3199). The camel still pushes a mob that only overlaps it.
#[test]
#[ignore = "daily"]
fn a_camel_and_its_rider_never_push_each_other() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    // The mobs the camel pushes, and its velocity after, with these mobs around: a husk on its back, and a zombie standing in its back half.
    let mut push = |zombie_too: bool| {
        let mut out = None;
        let mut riders = Vec::new();
        let rides = crate::mobs::WireRides(vec![(2, 1)]);
        with_prepared_test_world(&[], |_, types| {
            let mob = |id: u32, name: &str, at: Vec3| {
                let m = Mob::new(std::sync::Arc::new(types.types[name].clone()), 0.0);
                let base = crate::mobs::living::test_base(&m, id, at);
                let synced = MobSyncedWork::for_mob(&m, None);
                (m, base, synced)
            };
            let (camel, camel_base, camel_synced) =
                mob(1, "minecraft:camel", Vec3::new(0.5, 64.0, 0.5));
            let (husk, husk_base, husk_synced) =
                mob(2, "minecraft:husk", Vec3::new(0.5, 65.5, 1.0));
            riders.push(husk.seen(
                &husk_base,
                husk_synced.read(),
                &rides,
                None,
                &crate::items::Items::empty(),
            ));
            if zombie_too {
                let (zombie, zombie_base, zombie_synced) =
                    mob(3, "minecraft:zombie", Vec3::new(0.5, 64.0, 0.0));
                riders.push(zombie.seen(
                    &zombie_base,
                    zombie_synced.read(),
                    &rides,
                    None,
                    &crate::items::Items::empty(),
                ));
            }
            out = Some((camel, camel_base, camel_synced));
        });
        let (mut camel, mut camel_base, mut camel_synced) = out.unwrap();
        let mut events = Vec::new();
        with_prepared_test_world(&riders, |w, _| {
            let w = MobWorld {
                rides: &rides,
                ..w.clone()
            };
            push_entities(
                &mut camel,
                &mut camel_base,
                &mut camel_synced,
                &w,
                level,
                &mut events,
            )
        });
        let pushed: Vec<u32> = events
            .iter()
            .filter_map(|e| match e {
                MobEvent::Push {
                    target: Who::Mob(id),
                    ..
                } => Some(*id),
                _ => None,
            })
            .collect();
        (pushed, camel_base.velocity)
    };
    let (pushed, velocity) = push(false);
    assert_eq!(pushed, Vec::<u32>::new(), "the camel pushes its own rider");
    assert_eq!(velocity, Vec3::ZERO, "its rider pushes the camel");
    let (pushed, _) = push(true);
    assert_eq!(pushed, vec![3], "the camel pushes the zombie");
}

#[test]
#[ignore = "daily"]
fn sleeping_villager_vetoes_only_pushes_received_during_other_mobs_ticks() {
    let mut pair = None;
    with_prepared_test_world(&[], |_, types| {
        let make = |id, name: &str, x| {
            let m = Mob::new(std::sync::Arc::new(types.types[name].clone()), 0.0);
            let base = crate::mobs::living::test_base(&m, id, Vec3::new(x, 64.0, 0.5));
            let synced = MobSyncedWork::for_mob(&m, None);
            (m, base, synced)
        };
        let (mut villager, villager_base, villager_synced) = make(1, "minecraft:villager", 0.5);
        villager.extra.ints[1] = 1;
        pair = Some((
            (villager, villager_base, villager_synced),
            make(2, "minecraft:cow", 0.9),
        ));
    });
    let (
        (mut villager, mut villager_base, mut villager_synced),
        (mut cow, mut cow_base, mut cow_synced),
    ) = pair.unwrap();
    let mut events = Vec::new();
    with_prepared_test_world(
        &[villager.seen(
            &villager_base,
            villager_synced.read(),
            &crate::mobs::EmptyRides,
            None,
            &crate::items::Items::empty(),
        )],
        |w, _| {
            push_entities(
                &mut cow,
                &mut cow_base,
                &mut cow_synced,
                w,
                &mut crate::health::TestLevel::new(0).level(),
                &mut events,
            );
        },
    );
    assert!(events.is_empty());
    assert_eq!(cow_base.velocity, Vec3::ZERO);

    with_prepared_test_world(
        &[cow.seen(
            &cow_base,
            cow_synced.read(),
            &crate::mobs::EmptyRides,
            None,
            &crate::items::Items::empty(),
        )],
        |w, _| {
            push_entities(
                &mut villager,
                &mut villager_base,
                &mut villager_synced,
                w,
                &mut crate::health::TestLevel::new(0).level(),
                &mut events,
            );
        },
    );
    assert!(events.iter().any(|e| matches!(
        e,
        MobEvent::Push {
            target: Who::Mob(2),
            ..
        }
    )));
    assert!(villager_base.velocity.x < 0.0);
}

#[test]
#[ignore = "daily"]
fn sleeping_fox_vetoes_pushes_received_during_other_mobs_ticks() {
    let mut pair = None;
    with_prepared_test_world(&[], |_, types| {
        let make = |id, name: &str, x| {
            let m = Mob::new(std::sync::Arc::new(types.types[name].clone()), 0.0);
            let base = crate::mobs::living::test_base(&m, id, Vec3::new(x, 64.0, 0.5));
            let synced = MobSyncedWork::for_mob(&m, None);
            (m, base, synced)
        };
        let (mut fox, fox_base, fox_synced) = make(1, "minecraft:fox", 0.5);
        fox.extra.ints[0] |= super::super::fox::SLEEPING;
        pair = Some(((fox, fox_base, fox_synced), make(2, "minecraft:cow", 0.9)));
    });
    let ((mut fox, fox_base, fox_synced), (mut cow, mut cow_base, mut cow_synced)) = pair.unwrap();
    let mut events = Vec::new();
    with_prepared_test_world(
        &[fox.seen(
            &fox_base,
            fox_synced.read(),
            &crate::mobs::EmptyRides,
            None,
            &crate::items::Items::empty(),
        )],
        |w, _| {
            push_entities(
                &mut cow,
                &mut cow_base,
                &mut cow_synced,
                w,
                &mut crate::health::TestLevel::new(0).level(),
                &mut events,
            );
        },
    );
    assert!(events.is_empty());
    assert_eq!(cow_base.velocity, Vec3::ZERO);

    fox.extra.ints[0] &= !super::super::fox::SLEEPING;
    with_prepared_test_world(
        &[fox.seen(
            &fox_base,
            fox_synced.read(),
            &crate::mobs::EmptyRides,
            None,
            &crate::items::Items::empty(),
        )],
        |w, _| {
            push_entities(
                &mut cow,
                &mut cow_base,
                &mut cow_synced,
                w,
                &mut crate::health::TestLevel::new(0).level(),
                &mut events,
            );
        },
    );
    assert!(events.iter().any(|e| matches!(
        e,
        MobEvent::Push {
            target: Who::Mob(1),
            ..
        }
    )));
}

#[test]
#[ignore = "daily"]
fn a_ridden_horse_is_not_pushed_but_still_pushes() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let ridden = crate::mobs::WireRides(vec![(3, 1)]);
    let pair = || {
        let mut out = None;
        with_prepared_test_world(&[], |_, types| {
            let mob = |id: u32, name: &str, at: Vec3| {
                let m = Mob::new(std::sync::Arc::new(types.types[name].clone()), 0.0);
                let base = crate::mobs::living::test_base(&m, id, at);
                let synced = MobSyncedWork::for_mob(&m, None);
                (m, base, synced)
            };
            let horse = mob(1, "minecraft:horse", Vec3::new(0.5, 64.0, 0.5));
            let cow = mob(2, "minecraft:cow", Vec3::new(1.4, 64.0, 0.5));
            out = Some((horse, cow));
        });
        out.unwrap()
    };
    let pushed = |events: &[MobEvent]| -> Vec<u32> {
        events
            .iter()
            .filter_map(|e| match e {
                MobEvent::Push {
                    target: Who::Mob(id),
                    ..
                } => Some(*id),
                _ => None,
            })
            .collect()
    };
    let ((mut horse, mut horse_base, mut horse_synced), (cow, cow_base, cow_synced)) = pair();
    let mut events = Vec::new();
    with_prepared_test_world(
        &[cow.seen(
            &cow_base,
            cow_synced.read(),
            &ridden,
            None,
            &crate::items::Items::empty(),
        )],
        |w, _| {
            let w = MobWorld {
                rides: &ridden,
                ..w.clone()
            };
            push_entities(
                &mut horse,
                &mut horse_base,
                &mut horse_synced,
                &w,
                level,
                &mut events,
            )
        },
    );
    assert_eq!(pushed(&events), vec![2], "the ridden horse pushes the cow");
    assert_eq!(
        horse_base.velocity,
        Vec3::ZERO,
        "the cow pushes the ridden horse"
    );

    let ((horse, horse_base, horse_synced), (mut cow, mut cow_base, mut cow_synced)) = pair();
    let mut events = Vec::new();
    with_prepared_test_world(
        &[horse.seen(
            &horse_base,
            horse_synced.read(),
            &ridden,
            None,
            &crate::items::Items::empty(),
        )],
        |w, _| {
            let w = MobWorld {
                rides: &ridden,
                ..w.clone()
            };
            push_entities(
                &mut cow,
                &mut cow_base,
                &mut cow_synced,
                &w,
                level,
                &mut events,
            )
        },
    );
    assert_eq!(
        pushed(&events),
        Vec::<u32>::new(),
        "the cow pushes the ridden horse"
    );
    assert_eq!(
        cow_base.velocity,
        Vec3::ZERO,
        "a ridden horse is not pushable"
    );

    let ((horse, horse_base, horse_synced), (mut cow, mut cow_base, mut cow_synced)) = pair();
    let mut events = Vec::new();
    with_prepared_test_world(
        &[horse.seen(
            &horse_base,
            horse_synced.read(),
            &crate::mobs::EmptyRides,
            None,
            &crate::items::Items::empty(),
        )],
        |w, _| {
            push_entities(
                &mut cow,
                &mut cow_base,
                &mut cow_synced,
                w,
                level,
                &mut events,
            )
        },
    );
    assert_eq!(
        pushed(&events),
        vec![1],
        "the cow pushes a horse nobody rides"
    );
}
