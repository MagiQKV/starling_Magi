use super::*;

/// A mob of `kind` in a pool, its eyes under, after `ticks` base ticks.
fn air_after(kind: &str, air: i32, ticks: u32) -> i32 {
    let build = |world: &mut crate::world::World,
                 registry: &sunrise_world::registry::BlockRegistry| {
        world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
        );
        let water = registry.default_state("minecraft:water").unwrap();
        for x in 0..=4 {
            for z in 0..=4 {
                for y in 0..=8 {
                    world.set(x, y, z, water).unwrap();
                }
            }
        }
    };
    let mut out = None;
    crate::mobs::world::with_prepared_built_test_world(&[], build, |w, types| {
        let kind = std::sync::Arc::new(types.types[kind].clone());
        let mut m = Mob::new(kind, 0.0);
        let mut base = crate::mobs::living::test_base(&m, 1, Vec3::new(2.5, 3.0, 2.5));
        let mut synced = MobSyncedWork::for_mob(&m, None);
        synced.set_air(air);
        let mut events = Vec::new();
        let mut test_level = crate::health::TestLevel::new(0);
        for _ in 0..ticks {
            base_tick(
                &mut m,
                &mut base,
                &mut synced,
                w,
                &mut test_level.level(),
                &mut events,
            );
        }
        out = Some(synced.air());
    });
    out.unwrap()
}

/// `LivingEntity.canBreatheUnderWater` on the drown path: the `can_breathe_under_water` tag (a guardian and a copper golem are in it, an iron golem is not), with the baby happy ghast and the sulfur cube holding a block on top of it and the golem's own `decreaseAirSupply` holding its air. 300 ticks take the air from 300 to 0 and 20 more deal the drown's 2.
#[test]
#[ignore = "daily"]
fn the_types_the_jar_lists_breathe_under_water() {
    let build = |world: &mut crate::world::World,
                 registry: &sunrise_world::registry::BlockRegistry| {
        world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
        );
        let water = registry.default_state("minecraft:water").unwrap();
        for x in 0..=4 {
            for z in 0..=4 {
                for y in 0..=8 {
                    world.set(x, y, z, water).unwrap();
                }
            }
        }
    };
    crate::mobs::world::with_prepared_built_test_world(&[], build, |w, types| {
        let drowned = |w: &MobWorld, id: &str, baby: bool, body: Option<&str>| {
            let kind = std::sync::Arc::new(types.types[id].clone());
            let mut m = Mob::new(kind, 0.0);
            let mut base = crate::mobs::living::test_base(&m, 1, Vec3::new(2.5, 3.0, 2.5));
            let mut synced = MobSyncedWork::for_mob(&m, None);
            if baby {
                m.extra.age = -24000;
            }
            m.extra.set_body(body.map(Into::into));
            let start = synced.health();
            let mut events = Vec::new();
            let mut test_level = crate::health::TestLevel::new(0);
            for _ in 0..320 {
                base_tick(
                    &mut m,
                    &mut base,
                    &mut synced,
                    w,
                    &mut test_level.level(),
                    &mut events,
                );
            }
            (start - synced.health(), synced.air())
        };
        assert_eq!(drowned(w, "minecraft:guardian", false, None), (0.0, 300));
        assert_eq!(
            drowned(w, "minecraft:copper_golem", false, None),
            (0.0, 300)
        );
        // Not in the tag, and still no drowning damage: its decreaseAirSupply is the identity, so its air stays at 300 and it never refills.
        assert_eq!(drowned(w, "minecraft:iron_golem", false, None), (0.0, 300));
        assert_eq!(drowned(w, "minecraft:happy_ghast", false, None), (2.0, 0));
        assert_eq!(drowned(w, "minecraft:happy_ghast", true, None), (0.0, 300));
        assert_eq!(drowned(w, "minecraft:sulfur_cube", false, None), (2.0, 0));
        assert_eq!(
            drowned(w, "minecraft:sulfur_cube", false, Some("minecraft:stone")),
            (0.0, 300)
        );

        // A replacement swaps which types breathe, without rebuilding their types.
        let mut items = w.items.unwrap().clone();
        items.set_entity_type_tags(crate::items::EntityTypeTags::from_ordered(
            [(
                "minecraft:can_breathe_under_water".into(),
                vec!["minecraft:cow".into()],
            )]
            .into(),
            items.entity_type_tags.ids().clone(),
        ));
        let w = MobWorld {
            items: Some(&items),
            ..w.clone()
        };
        assert_eq!(drowned(&w, "minecraft:guardian", false, None), (2.0, 0));
        assert_eq!(drowned(&w, "minecraft:cow", false, None), (0.0, 300));
    });
}

/// `Dolphin.handleAirSupply` is empty and the dolphin isn't in `#can_breathe_under_water`: under water it loses a breath a tick from its 4800, as `LivingEntity.baseTick` takes it, so it must surface.
#[test]
#[ignore = "daily"]
fn a_dolphin_holds_its_breath_under_water() {
    let air = air_after("minecraft:dolphin", 4800, 10);
    assert_eq!(air, 4790);
}

/// `Dolphin.increaseAirSupply` hands back the whole 4800 maximum, so under Water Breathing a submerged dolphin is at 4800 on the next tick. An ordinary mob still climbs four at a time to 300, and a fish's own handler fills it to 300 in water. Air above the maximum is left alone.
#[test]
#[ignore = "daily"]
fn a_dolphin_refills_to_its_own_maximum() {
    let build = |world: &mut crate::world::World,
                 registry: &sunrise_world::registry::BlockRegistry| {
        world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
        );
        let water = registry.default_state("minecraft:water").unwrap();
        for x in 0..=4 {
            for z in 0..=4 {
                for y in 0..=8 {
                    world.set(x, y, z, water).unwrap();
                }
            }
        }
    };
    crate::mobs::world::with_prepared_built_test_world(&[], build, |w, types| {
        let after = |id: &str, start: i32, breathing: bool| {
            let kind = std::sync::Arc::new(types.types[id].clone());
            let mut m = Mob::new(kind, 0.0);
            let mut base = crate::mobs::living::test_base(&m, 1, Vec3::new(2.5, 3.0, 2.5));
            let mut synced = MobSyncedWork::for_mob(&m, None);
            if breathing {
                m.add_effect(&mut synced, "minecraft:water_breathing", 100, 0);
            }
            synced.set_air(start);
            let mut events = Vec::new();
            let mut test_level = crate::health::TestLevel::new(0);
            base_tick(
                &mut m,
                &mut base,
                &mut synced,
                w,
                &mut test_level.level(),
                &mut events,
            );
            (synced.air(), synced.health())
        };
        assert_eq!(after("minecraft:dolphin", 100, true), (4800, 10.0));
        assert_eq!(after("minecraft:dolphin", 4800, false).0, 4799);
        assert_eq!(after("minecraft:dolphin", 5000, true).0, 5000);
        assert_eq!(after("minecraft:zombie", 100, true).0, 104);
        assert_eq!(after("minecraft:zombie", 299, true).0, 300);
        assert_eq!(after("minecraft:cod", 100, false).0, 300);
    });
}

/// `WaterAnimal.handleAirSupply` asks `shouldTakeDrowningDamage`, which is `getAirSupply() <= -20`: a cod out of water with `{Air:-25}` still drowns, is reset to 0 and takes the 2.
#[test]
#[ignore = "daily"]
fn a_water_creature_below_minus_twenty_still_drowns() {
    crate::mobs::world::with_prepared_test_world(&[], |w, types| {
        let drowned = |start: i32| {
            let kind = std::sync::Arc::new(types.types["minecraft:cod"].clone());
            let mut m = Mob::new(kind, 0.0);
            let mut base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.5, 64.0, 0.5));
            let mut synced = MobSyncedWork::for_mob(&m, None);
            synced.set_air(start);
            let health = synced.health();
            let mut events = Vec::new();
            let mut test_level = crate::health::TestLevel::new(0);
            base_tick(
                &mut m,
                &mut base,
                &mut synced,
                w,
                &mut test_level.level(),
                &mut events,
            );
            (health - synced.health(), synced.air())
        };
        assert_eq!(drowned(-25), (2.0, 0));
        assert_eq!(drowned(-20), (2.0, 0));
    });
}

/// A copper golem is in `#can_breathe_under_water`: its air stays full.
#[test]
#[ignore = "daily"]
fn a_copper_golem_breathes_under_water() {
    let air = air_after("minecraft:copper_golem", 300, 10);
    assert_eq!(air, 300);
}
