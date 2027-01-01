use super::*;
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn breathing_effects_and_bubble_columns_preserve_mob_air() {
    crate::mobs::world::with_prepared_built_test_world(
        &[],
        |world, registry| {
            world
                .chunks
                .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
            for (x0, name) in [(6, "minecraft:water"), (10, "minecraft:bubble_column")] {
                let state = registry.default_state(name).unwrap();
                for x in x0..=x0 + 1 {
                    for z in 2..=3 {
                        for y in 63..=67 {
                            world.set(x, y, z, state).unwrap();
                        }
                    }
                }
            }
            // Mixed columns distinguish the eye-block query from feet position.
            for (x0, bubble_at_eye) in [(6, true), (10, false)] {
                for x in x0..=x0 + 1 {
                    for z in 6..=7 {
                        for y in 63..=67 {
                            let bubble = (y >= 65) == bubble_at_eye;
                            let name = if bubble {
                                "minecraft:bubble_column"
                            } else {
                                "minecraft:water"
                            };
                            world
                                .set(x, y, z, registry.default_state(name).unwrap())
                                .unwrap();
                        }
                    }
                }
            }
        },
        |world, types| {
            let kind = Arc::new(types.types["minecraft:cow"].clone());
            assert!(!kind.flags.needs_water);
            assert!(
                !world.entity_tag_bit(&kind, crate::items::EntityTypeTags::CAN_BREATHE_UNDER_WATER)
            );
            let mut rows = Vec::new();
            let mut failures = Vec::new();
            for (scene, x, z) in [
                (0, 2.5, 2.5),
                (1, 6.5, 2.5),
                (2, 10.5, 2.5),
                (3, 6.5, 6.5),
                (4, 10.5, 6.5),
            ] {
                for mask in 0..8 {
                    for air in [301, 300, 10, 0, -19, -20, -21] {
                        let mut mob = Mob::new(kind.clone(), 0.0);
                        let mut mob_base =
                            crate::mobs::living::test_base(&mob, 1, Vec3::new(x, 64.0, z));
                        let mut mob_synced = MobSyncedWork::for_mob(&mob, None);
                        mob_synced.set_air(air);
                        for (bit, effect) in [
                            (1, "minecraft:water_breathing"),
                            (2, "minecraft:conduit_power"),
                            (4, "minecraft:breath_of_the_nautilus"),
                        ] {
                            if mask & bit != 0 {
                                mob.add_effect(&mut mob_synced, effect, 100, 0);
                            }
                        }
                        base_tick(
                            &mut mob,
                            &mut mob_base,
                            &mut mob_synced,
                            world,
                            &mut crate::health::TestLevel::new(0).level(),
                            &mut Vec::new(),
                        );
                        assert_eq!(
                            mob.fluids.eye_in_water,
                            scene != 0,
                            "invalid fixture immersion"
                        );
                        rows.push(format!(
                            "{scene} {mask} {air} {} {:08x}",
                            mob_synced.air(),
                            mob_synced.health().to_bits()
                        ));
                        // Selected independent goldens from the pinned Cow.baseTick oracle. The parity harness compares all 280 air/health rows.
                        let expected = match (scene, mask, air) {
                            (1, 1, 10)
                            | (1, 2, 10)
                            | (1, 5, 10)
                            | (2, 0, 10)
                            | (2, 4, 10)
                            | (0, 4, 10)
                            | (3, 0, 10) => Some((14, 10.0)),
                            (1, 4, 10) | (4, 4, 10) => Some((10, 10.0)),
                            (4, 0, 10) => Some((9, 10.0)),
                            (1, 0, -19) => Some((0, 8.0)),
                            _ => None,
                        };
                        if let Some(expected) = expected
                            && (mob_synced.air(), mob_synced.health()) != expected
                        {
                            failures.push((
                                scene,
                                mask,
                                air,
                                mob_synced.air(),
                                mob_synced.health(),
                            ));
                        }
                    }
                }
            }
            if let Some(path) = std::env::var_os("SUNRISE_MOB_BREATHING_OUTPUT") {
                std::fs::write(path, rows.join("\n") + "\n").unwrap();
            }
            assert!(failures.is_empty(), "mob air/health differs: {failures:?}");
        },
    );
}
