#[cfg(test)]
use super::{Hook, cast_direction, entity_hit_margin, first_entity_hit, rebound};

/// `fishing_medium`'s surface: a bobber is in the medium below `floor(surface) + 1`, and a surface that is not finite, or under the bobber, is no medium.
#[test]
fn a_medium_holds_the_bobber_up_to_the_top_of_its_surface_block() {
    use sunrise_core::geometry::Vec3;
    let medium = |surface| mod_api::FishingMedium {
        surface,
        ..Default::default()
    };
    let at = |y| Vec3::new(0.5, y, 0.5);
    assert!(super::inside_medium(at(64.9), &medium(64.0)));
    assert!(!super::inside_medium(at(65.0), &medium(64.0)));
    assert!(super::inside_medium(at(-63.5), &medium(-64.0)));
    assert!(!super::inside_medium(at(-62.5), &medium(-64.0)));
    for surface in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -5.0] {
        assert!(
            !super::inside_medium(at(64.0), &medium(surface)),
            "{surface}"
        );
    }
}

/// `catchingFish`'s wait in a medium: one `nextInt(max - min + 1)` from `min`, less Lure, unclamped, and no range panics or overflows.
#[test]
fn a_mediums_lure_range_draws_once_and_never_overflows() {
    use sunrise_core::random::{LegacyRandom, RandomSource};
    // java.util.Random(42): nextInt(41) is 14, and the next nextInt(1000) is 763.
    let mut random = LegacyRandom::new(42);
    assert_eq!(super::lure_wait(&mut random, Some([20, 60]), 0), 34);
    assert_eq!(random.next_int_bound(1000).unwrap(), 763, "one draw");
    // Lure III (300 ticks) takes any wait of 20 to 60 below zero, not clamped.
    let mut random = LegacyRandom::new(42);
    assert_eq!(super::lure_wait(&mut random, Some([20, 60]), 300), -266);
    // [0, -5] is [1, 1] and [60, 20] is [60, 60]: the one value, after one draw.
    let mut random = LegacyRandom::new(42);
    assert_eq!(super::lure_wait(&mut random, Some([0, -5]), 0), 1);
    assert_eq!(super::lure_wait(&mut random, Some([60, 20]), 100), -40);
    // java.util.Random(7): nextInt(2147483647) is 1569164236.
    let mut random = LegacyRandom::new(7);
    assert_eq!(
        super::lure_wait(&mut random, Some([1, i32::MAX]), 0),
        1_569_164_237
    );
    let mut random = LegacyRandom::new(7);
    assert_eq!(
        super::lure_wait(&mut random, Some([i32::MAX, i32::MAX]), 300),
        i32::MAX - 300
    );
    assert_eq!(
        super::lure_wait(&mut random, Some([i32::MIN, i32::MIN]), i32::MAX),
        1 - i32::MAX
    );
}

/// Compare the production cast to a real FishingHook cast oracle.
#[test]
#[ignore = "requires prepared resources and the vanilla fishing reference"]
fn fishing_retrieve_reference() {
    run_fishing_retrieve_reference();
}

pub(in crate::game::server_side) fn run_fishing_retrieve_reference() {
    use sunrise_core::random::{LegacyRandom, RandomSource};
    let casts: Vec<serde_json::Value> = serde_json::from_slice(
        &std::fs::read(std::env::var_os("SUNRISE_FISHING_CAST_REFERENCE").unwrap()).unwrap(),
    )
    .unwrap();
    assert_eq!(casts.len(), 5, "missing vanilla cast cases");
    for row in casts {
        let mut random = LegacyRandom::new(row["seed"].as_i64().unwrap());
        let (sin, cos, vertical) = super::cast_direction(
            row["yaw"].as_f64().unwrap() as f32,
            row["pitch"].as_f64().unwrap() as f32,
        );
        let velocity = super::cast_velocity(sin, cos, vertical, &mut random);
        for (name, value) in [
            ("x_bits", velocity.x),
            ("y_bits", velocity.y),
            ("z_bits", velocity.z),
        ] {
            assert_eq!(value.to_bits() as i64, row[name].as_i64().unwrap(), "{row}");
        }
        assert_eq!(random.next_long(), row["next"].as_i64().unwrap(), "{row}");
    }
}
#[test]
fn a_breeze_deflects_the_hook_without_attaching_it() {
    use super::{EntityCollision, Hook, State};
    use sunrise_sim::store::entity_store::SyncBits;
    let mut hook = Hook::remote(Vec3::ZERO);
    let mut vel = Vec3::new(2.0, -0.4, 1.0);
    let mut random = sunrise_core::random::LegacyRandom::new(0);
    assert!(matches!(
        super::hit_entity(&mut hook, &mut vel, &mut random, 10, true),
        EntityCollision::Deflected { first: true, rot } if (170.0..190.0).contains(&rot)
    ));
    assert_eq!(hook.state, State::Flying);
    assert!(hook.sync_delta.contains(SyncBits::NEEDS));
    assert_eq!(vel, Vec3::new(-1.0, 0.2, -0.5));
    assert_eq!(
        super::hit_entity(&mut hook, &mut vel, &mut random, 10, true),
        EntityCollision::Deflected {
            first: false,
            rot: 0.0,
        }
    );
    assert_eq!(vel, Vec3::new(-1.0, 0.2, -0.5));
    assert!(matches!(
        super::hit_entity(&mut hook, &mut vel, &mut random, 11, true),
        EntityCollision::Deflected { first: true, rot } if (170.0..190.0).contains(&rot)
    ));
    assert_eq!(vel, Vec3::new(0.5, -0.1, 0.25));
}

#[test]
fn ordinary_targets_still_hook_and_a_deflection_requests_a_sync() {
    use super::{EntityCollision, Hook, State};
    use sunrise_sim::store::entity_store::SyncBits;
    let mut hook = Hook::remote(Vec3::ZERO);
    let mut vel = Vec3::new(2.0, 0.0, 0.0);
    let mut random = sunrise_core::random::LegacyRandom::new(0);
    super::hit_entity(&mut hook, &mut vel, &mut random, 10, true);
    assert!(hook.sync_delta.contains(SyncBits::NEEDS));
    assert_eq!(vel, Vec3::new(-1.0, -0.0, -0.0));
    assert_eq!(
        super::hit_entity(&mut hook, &mut vel, &mut random, 20, false),
        EntityCollision::Hooked
    );
    assert_eq!(hook.state, State::Flying);
    assert_eq!(vel, Vec3::new(-1.0, -0.0, -0.0));
}

#[test]
#[ignore = "run by tools/test_breeze_hook_parity.py"]
fn breeze_hook_parity_fixture() {
    run_breeze_hook_parity_fixture();
}

pub(in crate::game::server_side) fn run_breeze_hook_parity_fixture() {
    use super::{EntityCollision, Hook};
    use std::io::Write;
    use sunrise_sim::store::entity_store::SyncBits;
    let input =
        std::fs::read_to_string(std::env::var("SUNRISE_BREEZE_HOOK_INPUT").unwrap()).unwrap();
    let mut out =
        std::fs::File::create(std::env::var("SUNRISE_BREEZE_HOOK_OUTPUT").unwrap()).unwrap();
    for line in input.lines() {
        let parts: Vec<_> = line.split_whitespace().collect();
        let mut hook = Hook::remote(Vec3::ZERO);
        let mut vel = Vec3::new(
            parts[1].parse().unwrap(),
            parts[2].parse().unwrap(),
            parts[3].parse().unwrap(),
        );
        let mut random = sunrise_core::random::LegacyRandom::new(0);
        let mut trace = Vec::new();
        for target in &parts[4..] {
            hook.sync_delta = SyncBits::EMPTY;
            let response = super::hit_entity(
                &mut hook,
                &mut vel,
                &mut random,
                target.parse::<u32>().unwrap() + 10,
                true,
            );
            let sounds = i32::from(matches!(
                response,
                EntityCollision::Deflected { first: true, .. }
            ));
            let landed = i32::from(matches!(response, EntityCollision::Hooked));
            trace.push(format!(
                "{:016x},{:016x},{:016x}:{sounds}:{landed}:{}:{}",
                vel.x.to_bits(),
                vel.y.to_bits(),
                vel.z.to_bits(),
                i32::from(hook.sync_delta.contains(SyncBits::NEEDS)),
                i32::from(hook.hooked_in().is_some())
            ));
        }
        writeln!(out, "{}", trace.join(" ")).unwrap();
    }
}

#[cfg(test)]
use sunrise_core::geometry::Aabb;
use sunrise_core::geometry::Vec3;

#[test]
fn casting_straight_down_aims_down_and_straight_up_aims_up() {
    assert_eq!(cast_direction(0.0, 90.0).2, -5.0);
    assert_eq!(cast_direction(123.0, 89.9).2, -5.0);
    assert_eq!(cast_direction(0.0, -90.0).2, 5.0);
    assert_eq!(cast_direction(0.0, 0.0).2, 0.0);
}

#[test]
fn cast_direction_uses_the_vanilla_sine_table() {
    // pitch 45: y = -(sin(-a) / -cos(-a)) with table entries built independently.
    let a = f64::from(-45.0_f32 * std::f32::consts::PI / 180.0);
    let table = |i: i64| ((i & 65535) as f64 / 10430.378350470453).sin() as f32;
    let (s, c) = (
        table((a * 10430.378350470453) as i64),
        -table((a * 10430.378350470453 + 16384.0) as i64),
    );
    let (_, _, y) = cast_direction(0.0, 45.0);
    assert!((y - (-(s / c))).abs() < 1e-3, "{y}");
}

/// `HitResult.distanceTo` is squared: a hit 0.5 away rebounds at 0.25.
#[test]
fn a_block_hit_rebounds_by_the_squared_distance() {
    let v = Vec3::new(0.0, 0.0, -2.0);
    let hit = Vec3::new(0.0, 0.0, -0.5);
    assert_eq!(rebound(v, hit, Vec3::ZERO), Vec3::new(0.0, 0.0, -0.25));
}

#[test]
fn a_flying_hook_hits_a_small_target_between_ticks() {
    let target = Aabb::new(Vec3::new(0.45, -0.1, -0.1), Vec3::new(0.7, 0.15, 0.1));

    assert!(super::segment_entry(Vec3::ZERO, Vec3::new(0.8, 0.0, 0.0), target).is_some());
    assert!(super::segment_entry(Vec3::ZERO, Vec3::new(0.4, 0.0, 0.0), target).is_none());
}

#[test]
fn a_flying_hook_uses_vanillas_growing_entity_hit_margin() {
    let start = Vec3::ZERO;
    let end = Vec3::new(1.0, 0.0, 0.0);
    let target = Aabb::new(Vec3::new(0.5, 0.31, -0.1), Vec3::new(0.7, 0.5, 0.1));

    assert_eq!(entity_hit_margin(2), 0.0);
    assert_eq!(entity_hit_margin(8), 0.3);
    assert_eq!(
        first_entity_hit(start, end, entity_hit_margin(8), [(1, target)]).map(|(id, _)| id),
        None
    );
    let within_margin = Aabb::new(Vec3::new(0.5, 0.29, -0.1), Vec3::new(0.7, 0.5, 0.1));
    assert_eq!(
        first_entity_hit(start, end, entity_hit_margin(8), [(1, within_margin)]).map(|(id, _)| id),
        Some(1)
    );
}

#[test]
fn a_flying_hook_does_not_hit_a_target_it_starts_inside() {
    let target = Aabb::new(Vec3::new(-0.1, -0.1, -0.1), Vec3::new(0.7, 0.15, 0.1));

    assert_eq!(
        first_entity_hit(Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0), 0.0, [(1, target)])
            .map(|(id, _)| id),
        None
    );
}

#[test]
fn a_flying_hook_uses_the_first_target_along_its_path() {
    let start = Vec3::ZERO;
    let end = Vec3::new(1.0, 0.0, 0.0);
    let near = Aabb::new(Vec3::new(0.45, -0.1, -0.1), Vec3::new(0.7, 0.15, 0.1));
    let far = Aabb::new(Vec3::new(0.8, -0.1, -0.1), Vec3::new(0.95, 0.15, 0.1));

    assert_eq!(
        first_entity_hit(start, end, 0.0, [(2, far), (1, near)]).map(|(id, _)| id),
        Some(1)
    );
}

#[test]
fn bite_triggers_initial_downward_plunge_impulse() {
    use sunrise_core::random::{LegacyRandom, RandomSource};
    for seed in 0..100 {
        let mut hook = Hook::remote(Vec3::ZERO);
        let mut vel = Vec3::ZERO;
        hook.sync_random
            .set_seed(super::synchronized_seed([0, 0, 0, 1], seed));
        hook.nibble = super::bite_nibble(&mut LegacyRandom::new(seed));
        super::apply_biting(&mut hook, true, &mut vel);
        assert!(
            vel.y < 0.0,
            "vertical velocity should be negative on bite, got {}",
            vel.y
        );
        assert!(
            vel.y <= -0.24 && vel.y >= -0.40,
            "vertical velocity {} not between -0.24 and -0.40",
            vel.y
        );
        assert!(
            hook.nibble >= 20 && hook.nibble <= 40,
            "nibble {} not in 20..=40",
            hook.nibble
        );
    }
}

/// `FishingHook.pullEntity` scales the hook-to-owner vector by 0.1.
#[test]
fn reeling_pulls_a_hooked_minecart_a_tenth_of_the_way() {
    // Still cart at the origin, owner 10 east and 2 up: +1 x and +0.2 y, on top of the cart's own 0.5.
    let pulled = super::pull_hooked(
        Vec3::new(0.5, 0.0, 0.0),
        Vec3::ZERO,
        Vec3::new(10.0, 2.0, 0.0),
    );
    assert_eq!(pulled, Vec3::new(1.5, 0.2, 0.0));
}
