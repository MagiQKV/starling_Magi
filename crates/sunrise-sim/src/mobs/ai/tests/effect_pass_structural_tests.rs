use super::*;
use std::sync::Arc;

/// A pig with no prepared data, so the tests run anywhere.
fn mob() -> (Mob, EntityBase, MobSyncedWork) {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:pig".into();
    kind.species = Species::Pig;
    let m = Mob::new(Arc::new(kind), 0.0);
    let base = crate::mobs::living::test_base(&m, 4190, Vec3::ZERO);
    let synced = MobSyncedWork::for_mob(&m, None);
    (m, base, synced)
}

/// Runs the production server pass (`pause_hurt = true`) with `after` mutating the mob's effects.
fn run_pass(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    after: &mut dyn FnMut(&mut Mob, &mut EntityBase, &mut MobSyncedWork),
) {
    let mut level = crate::health::TestLevel::new(0);
    let pass = EffectPass::new(m);
    let _ = tick_effects_until_hurt(
        m,
        base,
        synced,
        crate::test_resources::server_loop_context(),
        &mut level.level(),
        None,
        after,
        true,
        pass,
    );
}

fn durations(m: &Mob) -> Vec<(&'static str, i32, i32)> {
    m.extra
        .effects
        .iter()
        .map(|e| (e.id, e.duration, e.amplifier))
        .collect()
}

#[test]
fn an_effect_tick_that_adds_an_effect_ends_the_pass() {
    let (mut m, mut base, mut synced) = mob();
    m.add_effect(&mut synced, "minecraft:speed", 10, 0);
    m.add_effect(&mut synced, "minecraft:slowness", 10, 0);
    run_pass(&mut m, &mut base, &mut synced, &mut |m, _, synced| {
        m.add_effect(synced, "minecraft:regeneration", 100, 0);
    });
    assert_eq!(
        durations(&m),
        [
            ("minecraft:speed", 9, 0),
            ("minecraft:slowness", 10, 0),
            ("minecraft:regeneration", 100, 0),
        ],
        "speed counts down; slowness is not advanced"
    );
}

#[test]
fn an_effect_tick_that_removes_an_effect_ends_the_pass() {
    let (mut m, mut base, mut synced) = mob();
    m.add_effect(&mut synced, "minecraft:speed", 10, 0);
    m.add_effect(&mut synced, "minecraft:slowness", 10, 0);
    m.add_effect(&mut synced, "minecraft:weakness", 10, 0);
    run_pass(&mut m, &mut base, &mut synced, &mut |m, _, synced| {
        m.retain_effects(synced, |e| e.id != "minecraft:weakness");
    });
    assert_eq!(
        durations(&m),
        [("minecraft:speed", 9, 0), ("minecraft:slowness", 10, 0)],
        "weakness goes; slowness behind it stays"
    );
}

#[test]
fn an_effect_tick_that_clears_and_adds_ends_the_pass() {
    let (mut m, mut base, mut synced) = mob();
    m.add_effect(&mut synced, "minecraft:slowness", 10, 0);
    m.add_effect(&mut synced, "minecraft:weakness", 10, 0);
    run_pass(&mut m, &mut base, &mut synced, &mut |m, _, synced| {
        m.retain_effects(synced, |_| false);
        m.add_effect(synced, "minecraft:regeneration", 900, 0);
    });
    assert_eq!(
        durations(&m),
        [("minecraft:regeneration", 900, 0)],
        "the new effect waits; the old ones are gone"
    );
}

#[test]
fn an_expiring_effect_whose_tick_edits_the_list_is_not_removed() {
    let (mut m, mut base, mut synced) = mob();
    m.add_effect(&mut synced, "minecraft:speed", 1, 0);
    m.add_effect(&mut synced, "minecraft:slowness", 10, 0);
    run_pass(&mut m, &mut base, &mut synced, &mut |m, _, synced| {
        m.add_effect(synced, "minecraft:regeneration", 100, 0);
    });
    assert_eq!(
        durations(&m),
        [
            ("minecraft:speed", 0, 0),
            ("minecraft:slowness", 10, 0),
            ("minecraft:regeneration", 100, 0),
        ],
        "speed counts to 0 but stays; slowness is not advanced"
    );
}

#[test]
fn an_expiring_mod_effect_that_edits_the_list_is_not_removed() {
    struct Refuser;
    impl crate::mobs::ModEffectTicks for Refuser {
        fn effect_expired(&self, _: u32, _: usize, _: i32, _: &mut bool) {}
        fn tick_mod_effect(
            &self,
            _: usize,
            _: &Mob,
            _: &EntityBase,
            _: MobSyncedRef<'_>,
            _: i32,
            _: i32,
        ) -> crate::mobs::ModEffectTick {
            crate::mobs::ModEffectTick {
                keep: false,
                actions: Vec::new(),
            }
        }
    }
    let (mut m, mut base, mut synced) = mob();
    m.add_effect(&mut synced, "h4190:refuse", 7, 0);
    m.extra.effects[0].registry_index = Some(0);
    m.add_effect(&mut synced, "minecraft:slowness", 10, 0);
    let mods = Refuser;
    let mut level = crate::health::TestLevel::new(0);
    let pass = EffectPass::new(&m);
    let _ = tick_effects_until_hurt(
        &mut m,
        &mut base,
        &mut synced,
        crate::test_resources::server_loop_context(),
        &mut level.level(),
        Some(&mods),
        &mut |m, _, synced| {
            m.add_effect(synced, "minecraft:regeneration", 100, 0);
        },
        true,
        pass,
    );
    assert_eq!(
        durations(&m),
        [
            ("h4190:refuse", 7, 0),
            ("minecraft:slowness", 10, 0),
            ("minecraft:regeneration", 100, 0),
        ],
        "the refused instance stays at its duration"
    );
}

#[test]
fn an_in_place_effect_update_does_not_end_the_pass() {
    let (mut m, mut base, mut synced) = mob();
    m.add_effect(&mut synced, "minecraft:speed", 10, 0);
    m.add_effect(&mut synced, "minecraft:slowness", 10, 0);
    let mut updated = false;
    run_pass(&mut m, &mut base, &mut synced, &mut |m, _, synced| {
        if !updated {
            updated = true;
            // Same key: `MobEffectInstance.update`, not a new map entry.
            m.add_effect(synced, "minecraft:speed", 10, 1);
        }
    });
    assert_eq!(
        durations(&m),
        [("minecraft:speed", 9, 1), ("minecraft:slowness", 9, 0)],
        "the in-place update invalidates nothing"
    );
}

#[test]
fn rolling_back_an_in_place_effect_update_does_not_end_the_pass() {
    let (mut m, mut base, mut synced) = mob();
    m.add_effect(&mut synced, "minecraft:speed", 10, 0);
    m.add_effect(&mut synced, "minecraft:slowness", 10, 0);
    let mut rolled_back = false;
    run_pass(&mut m, &mut base, &mut synced, &mut |m, _, synced| {
        if !rolled_back {
            rolled_back = true;
            let snapshot = m.extra.effects.clone();
            m.add_effect(synced, "minecraft:speed", 10, 1);
            m.restore_effects_snapshot(snapshot);
        }
    });
    assert_eq!(
        durations(&m),
        [("minecraft:speed", 9, 0), ("minecraft:slowness", 9, 0)],
        "restoring an aborted in-place refresh does not invalidate the pass"
    );
}

#[test]
fn removing_an_earlier_effect_still_counts_down_the_ticking_instance() {
    let (mut m, mut base, mut synced) = mob();
    m.add_effect(&mut synced, "minecraft:speed", 10, 0);
    m.add_effect(&mut synced, "minecraft:wither", 40, 0);
    m.add_effect(&mut synced, "minecraft:slowness", 10, 0);
    let mut step = 0;
    run_pass(&mut m, &mut base, &mut synced, &mut |m, _, synced| {
        step += 1;
        if step == 2 {
            // During wither's tick, remove the already-ticked speed at index 0.
            m.retain_effects(synced, |e| e.id != "minecraft:speed");
        }
    });
    assert_eq!(
        durations(&m),
        [("minecraft:wither", 39, 0), ("minecraft:slowness", 10, 0)],
        "wither relocates and counts down 40 -> 39; slowness behind it does not tick"
    );
}

#[test]
fn clearing_and_re_adding_same_effect_does_not_tick_down_the_replacement() {
    let (mut m, mut base, mut synced) = mob();
    m.add_effect(&mut synced, "minecraft:regeneration", 10, 0);
    m.add_effect(&mut synced, "minecraft:slowness", 10, 0);
    run_pass(&mut m, &mut base, &mut synced, &mut |m, _, synced| {
        m.retain_effects(synced, |_| false);
        m.add_effect(synced, "minecraft:regeneration", 900, 1);
    });
    assert_eq!(
        durations(&m),
        [("minecraft:regeneration", 900, 1)],
        "the replacement keeps its full 900 ticks and ends the pass"
    );
}
