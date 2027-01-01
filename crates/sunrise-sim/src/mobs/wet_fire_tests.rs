use super::*;
use crate::mobs::TestMob;
use std::sync::Arc;

#[test]
fn species_fire_immunity_blocks_both_sources_of_on_fire() {
    let mut kind = crate::mobs::sensor_scan_tests::kind();
    Arc::make_mut(&mut kind).flags.fire_immune = true;
    let mut mob = TestMob::new(1, kind, Vec3::ZERO, 0.0);

    for (fire_ticks, synced_on_fire) in [(20, false), (0, true)] {
        mob.base.fire_ticks = fire_ticks;
        assert!(!mob.is_on_fire_with_synced(&mob.base, synced_on_fire));
    }
}

fn pig(types: &crate::mobs::MobTypes, no_ai: bool, immune: bool, fire: i32) -> TestMob {
    let mut kind = types.types["minecraft:pig"].clone();
    kind.flags.fire_immune = immune;
    let mut mob = TestMob::new(1, Arc::new(kind), Vec3::ZERO, 0.0);
    mob.synced.set_no_ai(no_ai);
    mob.synced.set_no_gravity(true);
    mob.persistent = true;
    mob.ai.goals = GoalSelector::default();
    mob.ai.targets = GoalSelector::default();
    mob.base.fire_ticks = fire;
    mob.random = sunrise_core::random::LegacyRandom::new(1);
    mob
}

fn step(mob: &mut TestMob, w: &MobWorld, environment: &str) -> (f32, i32, usize) {
    let mut scene = w.clone();
    scene.raining = environment == "rain" || environment.ends_with("_rain");
    let position = if environment == "water" {
        Vec3::new(2.5, 3.0, 2.5)
    } else if environment.starts_with("lava_") {
        Vec3::new(7.5, 64.2, 2.5)
    } else if environment.starts_with("fire_") {
        Vec3::new(12.5, 64.2, 2.5)
    } else {
        Vec3::new(10.5, 64.0, 10.5)
    };
    crate::mobs::set_base_position(&mut mob.base, position);
    mob.previous = mob.base.position();
    mob.base.velocity = Vec3::ZERO;
    assert_eq!(in_rain(&mob.mob, &mob.base, &scene), scene.raining);
    let mut events = Vec::new();
    let old_pos = mob.server_old().pos;
    assert!(tick(
        &mut mob.turn(),
        old_pos,
        &scene,
        &mut crate::health::TestLevel::new(2).level(),
        &mut events
    ));
    let sounds = events
        .iter()
        .filter(|event| matches!(event, MobEvent::Sound("entity.generic.extinguish_fire", ..)))
        .count();
    (mob.synced.health(), mob.base.fire_ticks, sounds)
}

#[test]
#[ignore = "daily"]
fn wet_fire_damage_and_extinguishing_follow_the_full_mob_tick() {
    let root = std::env::var_os("SUNRISE_TEST_RESOURCES").expect("SUNRISE_TEST_RESOURCES");
    assert!(crate::mobs::world::with_resource_test_world(
        std::path::Path::new(&root),
        &[],
        true,
        true,
        |world, registry| {
            let biomes = crate::biome::Biomes::load(
                &sunrise_assets::resource_source::ResourceRoot::directory(root.clone().into()),
            )
            .unwrap();
            let plains = biomes.id("minecraft:plains");
            let mut chunk = crate::chunk::Chunk::empty(0, 0);
            for section in &mut chunk.sections {
                for i in 0..64 {
                    Arc::make_mut(section).biomes.set(i, u32::from(plains));
                }
            }
            world.chunks.insert((0, 0), Arc::new(chunk));
            let water = registry.default_state("minecraft:water").unwrap();
            for x in 0..=4 {
                for z in 0..=4 {
                    for y in 0..=8 {
                        world.set(x, y, z, water).unwrap();
                    }
                }
            }
            let lava = registry.default_state("minecraft:lava").unwrap();
            for x in 6..=8 {
                for z in 0..=4 {
                    world.set(x, 64, z, lava).unwrap();
                }
            }
            world
                .set(12, 64, 2, registry.default_state("minecraft:fire").unwrap())
                .unwrap();
        },
        |w, types| {
            let mut failures = Vec::new();
            let mut observations = 0;
            let mut check = |label: String, actual, expected| {
                observations += 1;
                println!("WET_FIRE {label} actual={actual:?} expected={expected:?}");
                if actual != expected {
                    failures.push(format!("{label}: {actual:?} != {expected:?}"));
                }
            };
            for no_ai in [true, false] {
                for environment in ["dry", "water", "rain"] {
                    for fire in [0, 1, 19, 20, 21, 40] {
                        let mut mob = pig(types, no_ai, false, fire);
                        let damage = if fire > 0 && fire % 20 == 0 { 1.0 } else { 0.0 };
                        let remaining = if environment == "dry" {
                            (fire - 1).max(0)
                        } else {
                            0
                        };
                        let sound = usize::from(environment != "dry" && fire > 1);
                        check(
                            format!("NoAI={no_ai} {environment} fire={fire}"),
                            step(&mut mob, w, environment),
                            (10.0 - damage, remaining, sound),
                        );
                    }
                }
                for wet in ["water", "rain"] {
                    let mut mob = pig(types, no_ai, false, 21);
                    for (environment, expected) in [
                        ("dry", (10.0, 20, 0)),
                        (wet, (9.0, 0, 1)),
                        ("dry", (9.0, 0, 0)),
                    ] {
                        check(
                            format!("NoAI={no_ai} transition={wet}/{environment}"),
                            step(&mut mob, w, environment),
                            expected,
                        );
                    }
                }
                for environment in ["dry", "water", "rain"] {
                    let mut mob = pig(types, no_ai, true, 20);
                    check(
                        format!("NoAI={no_ai} immune {environment}"),
                        step(&mut mob, w, environment),
                        (10.0, 0, 0),
                    );
                }
            }
            assert_eq!(observations, 54);
            assert!(failures.is_empty(), "{}", failures.join("\n"));
            for no_ai in [true, false] {
                for environment in ["lava_dry", "lava_rain", "fire_dry", "fire_rain"] {
                    for fire in [0, 1, 20] {
                        let mut mob = pig(types, no_ai, false, fire);
                        let actual = step(&mut mob, w, environment);
                        println!(
                            "WET_FIRE NoAI={no_ai} {environment} fire={fire} actual={actual:?}"
                        );
                    }
                }
                let mut mob = pig(types, no_ai, false, 0);
                for _ in 0..2 {
                    let actual = step(&mut mob, w, "lava_rain");
                    println!("WET_FIRE NoAI={no_ai} lava_rain_repeat fire=0 actual={actual:?}");
                }
            }
            // Entity.applyEffectsFromBlocks resets a negative Fire to 0 on the
            // first tick it is not burning, with and without AI.
            for no_ai in [false, true] {
                let mut mob = pig(types, no_ai, false, -1);
                assert_eq!(step(&mut mob, w, "dry").1, 0, "NoAI={no_ai}");
            }
            // Check the RNG state at the actual contact/extinguish boundary:
            // silent new ignition consumes no pitch draws; an existing burn
            // consumes exactly the two draws used by vanilla's hiss.
            for block in ["lava", "fire"] {
                for fire in [0, 1, 20] {
                    let mut dry = pig(types, true, false, fire);
                    let mut wet = dry.clone();
                    let (dry_hp, _, _) = step(&mut dry, w, &format!("{block}_dry"));
                    let sounds = usize::from(fire > 1);
                    assert_eq!(
                        step(&mut wet, w, &format!("{block}_rain")),
                        (dry_hp, 0, sounds)
                    );
                    for _ in 0..sounds * 2 {
                        dry.random.next_float();
                    }
                    assert_eq!(wet.random.state(), dry.random.state());
                }
            }
        }
    ));
}
