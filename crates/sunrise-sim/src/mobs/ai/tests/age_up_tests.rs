use super::*;
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn sleep_answer_is_applied_with_or_without_ai() {
    crate::mobs::world::with_prepared_test_world(&[], |w, types| {
        for no_ai in [false, true] {
            for may_continue in [false, true] {
                let kind = Arc::new(types.types["minecraft:villager"].clone());
                let mut m = Mob::new(kind, 0.0);
                let mut base = crate::mobs::living::test_base(&m, 1, Vec3::new(4.0, 220.0, 4.0));
                let mut synced = MobSyncedWork::for_mob(&m, None);
                synced.set_no_ai(no_ai);
                synced.set_no_gravity(true);
                m.persistent = true;
                m.extra.ints[1] = 1;
                let ext = super::super::villager::ext_mut(&mut m);
                ext.sleeping_pos = Some([4, 220, 4]);
                ext.may_continue_sleeping = Some(may_continue);
                let old_pos = m.server_old().pos;
                tick(
                    &mut MobTurn {
                        mob: &mut m,
                        base: &mut base,
                        synced: &mut synced,
                    },
                    old_pos,
                    w,
                    &mut crate::health::TestLevel::new(0).level(),
                    &mut Vec::new(),
                );
                assert_eq!(
                    super::super::villager::sleeping(&m),
                    may_continue,
                    "NoAI={no_ai}"
                );
            }
        }
    });
}

/// Official Java 26.3: NoAI leaves both age clocks running. AgeLocked holds a baby's age, but a positive breeding cooldown still expires. An undead horse's `canAgeUp` is false, so its foal's age never moves.
#[test]
#[ignore = "daily"]
fn age_clocks_tick_with_no_ai_and_respect_baby_age_lock() {
    crate::mobs::world::with_prepared_test_world(&[], |w, types| {
        for species in [
            "pig",
            "cow",
            "horse",
            "turtle",
            "skeleton_horse",
            "zombie_horse",
        ] {
            for no_ai in [true, false] {
                for locked in [false, true] {
                    for age in [-2, 2] {
                        let kind = Arc::new(types.types[&format!("minecraft:{species}")].clone());
                        let mut m = Mob::new(kind, 0.0);
                        let mut base =
                            crate::mobs::living::test_base(&m, 1, Vec3::new(4.0, 220.0, 4.0));
                        let mut synced = MobSyncedWork::for_mob(&m, None);
                        synced.set_no_ai(no_ai);
                        synced.set_no_gravity(true);
                        m.persistent = true;
                        synced.set_age_locked(locked);
                        super::super::finalize::set_age(&mut m, &mut base, &mut synced, age, None);
                        let (mut test_level, mut events) =
                            (crate::health::TestLevel::new(0), Vec::new());
                        let level = &mut test_level.level();
                        let expected = if age > 0 {
                            [1, 0, 0, 0]
                        } else if locked || matches!(species, "skeleton_horse" | "zombie_horse") {
                            [-2, -2, -2, -2]
                        } else {
                            [-1, 0, 0, 0]
                        };
                        for (elapsed, expected_age) in expected.into_iter().enumerate() {
                            let previous_age = m.extra.age;
                            let previous_position = base.position();
                            let old_pos = m.server_old().pos;
                            tick(
                                &mut MobTurn {
                                    mob: &mut m,
                                    base: &mut base,
                                    synced: &mut synced,
                                },
                                old_pos,
                                w,
                                level,
                                &mut events,
                            );
                            assert_eq!(
                                m.extra.age,
                                expected_age,
                                "{species}: NoAI={no_ai}, AgeLocked={locked}, initial Age={age}, tick={}",
                                elapsed + 1
                            );
                            if no_ai {
                                assert_eq!(base.velocity, Vec3::ZERO);
                                // Growing dimensions can reposition the mob at adulthood.
                                if previous_age != -1 || expected_age != 0 {
                                    assert_eq!(base.position(), previous_position);
                                }
                            }
                        }
                        if species == "turtle" && age < 0 && !locked {
                            assert_eq!(
                                events
                                    .iter()
                                    .filter(|event| matches!(
                                        event,
                                        MobEvent::GiftLoot {
                                            table: "minecraft:gameplay/turtle_grow",
                                            ..
                                        }
                                    ))
                                    .count(),
                                1,
                                "growing up drops one scute"
                            );
                        }
                    }
                }
            }
        }
    });
}

/// A baby goat `age` ticks from adulthood, from no vanilla data.
fn baby_goat(age: i32) -> (Mob, EntityBase, MobSyncedWork) {
    let mut kind = crate::mobs::sensor_scan_tests::kind();
    let k = Arc::make_mut(&mut kind);
    k.id = "minecraft:goat".into();
    k.species = Species::Goat;
    let mut m = Mob::new(kind, 0.0);
    let mut base = crate::mobs::living::test_base(&m, 1, Vec3::ZERO);
    let mut synced = MobSyncedWork::for_mob(&m, None);
    // setAge(-24000) as finalizeSpawn does, whose own crossing is where `Goat.ageBoundaryReached` gives the newborn its 1.0.
    super::super::finalize::set_age(&mut m, &mut base, &mut synced, age, None);
    (m, base, synced)
}

/// `AgeableMob.ageUp` ends in `setAge`, and `setAge` is where `Goat.ageBoundaryReached` sets the attack damage to 2.0 for an adult: feeding a baby goat its last two meals makes it a 2.0 goat, and the meal that leaves it one tick short keeps the baby's 1.0.
#[test]
fn feeding_a_baby_goat_past_its_boundary_sets_the_adult_attack_damage() {
    let (mut m, mut base, mut synced) = baby_goat(-21);
    assert_eq!(m.attrs.attack_damage, 1.0, "a newborn goat hits for 1");

    // 20 ticks of growth: age -1, still a baby.
    age_up(&mut m, &mut base, &mut synced, 1, true);
    assert!(m.is_baby());
    assert_eq!(m.attrs.attack_damage, 1.0);

    // The next 20 ticks cross the boundary.
    age_up(&mut m, &mut base, &mut synced, 1, true);
    assert!(!m.is_baby());
    assert_eq!(m.attrs.attack_damage, 2.0);
}

/// The same crossing on the tick path: `AgeableMob.aiStep` also ages the mob through `setAge`, so a goat on its last baby tick grows up with the adult damage rather than keeping the baby's.
#[test]
#[ignore = "daily"]
fn a_goat_that_grows_up_on_its_tick_gets_the_adult_attack_damage() {
    let mut out: Option<(bool, f32)> = None;
    crate::mobs::world::with_prepared_test_world(&[], |w, types| {
        let kind = Arc::new(types.types["minecraft:goat"].clone());
        let mut m = Mob::new(kind, 0.0);
        let mut base = crate::mobs::living::test_base(&m, 1, Vec3::ZERO);
        let mut synced = MobSyncedWork::for_mob(&m, None);
        // As a natural spawn leaves it, then on its last baby tick.
        super::super::finalize::goat_spawn(
            &mut m,
            &mut base,
            &mut synced,
            &mut sunrise_core::random::LegacyRandom::new(0),
        );
        super::super::finalize::set_age(&mut m, &mut base, &mut synced, -1, None);
        let (mut test_level, mut events) = (crate::health::TestLevel::new(0), Vec::new());
        let level = &mut test_level.level();
        let old_pos = m.server_old().pos;
        tick(
            &mut MobTurn {
                mob: &mut m,
                base: &mut base,
                synced: &mut synced,
            },
            old_pos,
            w,
            level,
            &mut events,
        );
        out = Some((m.is_baby(), m.attrs.attack_damage));
    });
    let (baby, damage) = out.unwrap();
    assert!(!baby, "the tick that reaches 0 grows it up");
    assert_eq!(damage, 2.0);
}
