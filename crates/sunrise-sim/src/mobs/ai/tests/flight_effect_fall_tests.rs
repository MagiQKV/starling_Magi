use super::*;
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn flight_effects_reset_accumulated_fall_distance_even_without_ai() {
    crate::mobs::world::with_prepared_built_test_world(
        &[],
        |world, _| {
            world
                .chunks
                .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
        },
        |world, types| {
            let mut failures = Vec::new();
            let mut rows = Vec::new();
            for effect in [
                None,
                Some("minecraft:levitation"),
                Some("minecraft:slow_falling"),
            ] {
                for no_ai in [false, true] {
                    for velocity_y in [0.0, 0.2, -0.2] {
                        let kind = Arc::new(types.types["minecraft:cow"].clone());
                        let mut mob = Mob::new(kind, 0.0);
                        let mut mob_base =
                            crate::mobs::living::test_base(&mob, 1, Vec3::new(2.5, 64.0, 2.5));
                        let mut mob_synced = MobSyncedWork::for_mob(&mob, None);
                        mob_synced.set_no_ai(no_ai);
                        mob_synced.set_no_gravity(true);
                        mob.persistent = true;
                        mob_base.fall_distance = 12.0;
                        mob_base.velocity.y = velocity_y;
                        if let Some(effect) = effect {
                            mob.add_effect(&mut mob_synced, effect, 100, 0);
                        }
                        let mut test_level = crate::health::TestLevel::new(0);
                        let old_pos = mob.server_old().pos;
                        assert!(tick(
                            &mut MobTurn {
                                mob: &mut mob,
                                base: &mut mob_base,
                                synced: &mut mob_synced,
                            },
                            old_pos,
                            world,
                            &mut test_level.level(),
                            &mut Vec::new()
                        ));
                        // The pinned Java aiStep resets before travel. A downward move then adds 0.2F of NEW fall distance; NoAI skips movement but must still erase the old fall.
                        let expected = match (effect.is_some(), no_ai, velocity_y < 0.0) {
                            (false, false, true) => 12.200000002980232,
                            (true, false, true) => 0.20000000298023224,
                            (false, _, _) => 12.0,
                            (true, _, _) => 0.0,
                        };
                        let name = effect.unwrap_or("none").trim_start_matches("minecraft:");
                        rows.push(format!(
                            "{name} {no_ai} {:016x} {:016x}",
                            velocity_y.to_bits(),
                            mob_base.fall_distance.to_bits()
                        ));
                        if mob_base.fall_distance != expected {
                            failures.push((effect, no_ai, velocity_y, mob_base.fall_distance));
                        }
                    }
                }
            }
            if let Some(path) = std::env::var_os("SUNRISE_MOB_FALL_RESET_OUTPUT") {
                std::fs::write(path, rows.join("\n") + "\n").unwrap();
            }
            assert!(failures.is_empty(), "fall distance differs: {failures:?}");
        },
    );
}
