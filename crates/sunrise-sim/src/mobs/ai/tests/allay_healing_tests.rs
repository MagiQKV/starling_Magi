use super::*;
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn allays_heal_on_tenth_ticks_without_enabling_noai_work() {
    crate::mobs::world::with_prepared_test_world(&[], |w, types| {
        for no_ai in [true, false] {
            for initial in [10.0_f32, 19.5, 20.0] {
                let kind = Arc::new(types.types["minecraft:allay"].clone());
                let mut mob = Mob::new(kind, 0.0);
                let mut mob_base =
                    crate::mobs::living::test_base(&mob, 1, Vec3::new(16.5, 101.0, 16.5));
                let mut mob_synced = MobSyncedWork::for_mob(&mob, None);
                mob_synced.set_no_ai(no_ai);
                mob_synced.set_no_gravity(true);
                mob.persistent = true;
                mob_synced.set_health(initial);
                mob.extra.ints[2] = 37;
                mob.extra.allay.get_or_insert_with(Default::default);
                super::super::allay::set_pickup_cooldown(&mut mob, Some(41));
                mob.extra.egg_time = 30;
                assert_eq!(mob.attrs.max_health, 20.0);
                assert_eq!(mob_base.tick_count, 0);
                let mut test_level = crate::health::TestLevel::new(0);
                let mut level = test_level.level();
                let mut events = Vec::new();
                for elapsed in 1..=20 {
                    let old_pos = mob.server_old().pos;
                    assert!(tick(
                        &mut MobTurn {
                            mob: &mut mob,
                            base: &mut mob_base,
                            synced: &mut mob_synced
                        },
                        old_pos,
                        w,
                        &mut level,
                        &mut events
                    ));
                    assert_eq!(mob_base.tick_count, elapsed);
                    assert_eq!(
                        mob_synced.health(),
                        (initial + (elapsed / 10) as f32).min(20.0),
                        "NoAI={no_ai}, initial={initial}, tick={elapsed}"
                    );
                    assert_eq!(mob.extra.egg_time, 30 - elapsed as i32);
                    let skipped = if no_ai { 0 } else { elapsed as i32 };
                    assert_eq!(mob.extra.ints[2], 37 - skipped);
                    assert_eq!(
                        super::super::allay::pickup_cooldown(&mob),
                        Some(41 - skipped)
                    );
                }
            }
        }
    });
}
