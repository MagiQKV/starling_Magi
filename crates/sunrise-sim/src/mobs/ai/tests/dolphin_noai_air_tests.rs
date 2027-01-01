use super::*;
use std::sync::Arc;

fn check(water: bool, no_ai: bool, initial: i32, expected: [i32; 2]) {
    let build = |world: &mut crate::world::World,
                 registry: &sunrise_world::registry::BlockRegistry| {
        world
            .chunks
            .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
        if water {
            let water = registry.default_state("minecraft:water").unwrap();
            for x in 0..=4 {
                for z in 0..=4 {
                    for y in 0..=8 {
                        world.set(x, y, z, water).unwrap();
                    }
                }
            }
        }
    };
    crate::mobs::world::with_prepared_built_test_world(&[], build, |w, types| {
        let kind = Arc::new(types.types["minecraft:dolphin"].clone());
        let mut mob = Mob::new(kind, 0.0);
        let mut mob_base = crate::mobs::living::test_base(&mob, 1, Vec3::new(2.5, 3.0, 2.5));
        let mut mob_synced = MobSyncedWork::for_mob(&mob, None);
        mob_synced.set_no_ai(no_ai);
        mob_synced.set_no_gravity(true);
        mob.persistent = true;
        mob.attrs.speed = 0.0;
        mob_synced.set_air(initial);
        let mut test_level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        assert_eq!(mob_synced.health(), 10.0);
        assert_eq!(mob.max_air_supply(), 4800);
        for (index, expected) in expected.into_iter().enumerate() {
            let old_pos = mob.server_old().pos;
            assert!(tick(
                &mut MobTurn {
                    mob: &mut mob,
                    base: &mut mob_base,
                    synced: &mut mob_synced,
                },
                old_pos,
                w,
                &mut test_level.level(),
                &mut events
            ));
            assert_eq!(mob_base.tick_count, (index + 1) as u32);
            assert_eq!(mob.fluids.eye_in_water, water);
            assert_eq!(mob_synced.health(), 10.0);
            assert_eq!(mob_synced.no_ai(), no_ai);
            assert_eq!(
                mob_synced.air(),
                expected,
                "water={water}, NoAI={no_ai}, initial={initial}, tick={}",
                index + 1
            );
        }
    });
}

/// `Dolphin.tick` restores max air after super.tick for a NoAI dolphin, even when that superclass tick refilled or consumed loaded air.
#[test]
#[ignore = "daily"]
fn noai_dolphins_restore_air_after_the_full_mob_tick() {
    for water in [false, true] {
        for initial in [4800, 100] {
            check(water, true, initial, [4800, 4800]);
        }
    }
}

/// The NoAI exception must not suppress normal underwater consumption.
#[test]
#[ignore = "daily"]
fn normal_dolphins_keep_their_underwater_countdown() {
    check(true, false, 4800, [4799, 4798]);
}
