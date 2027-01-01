use super::*;
use std::sync::Arc;

/// `LivingEntity.aiStep`'s freezing, through `freeze_tick`: powder snow builds a mob's frozen ticks towards the 140 that freeze it, and at 140 a tick that falls on the 40-tick damage interval hurts it by 1. A skeleton answers `canFreeze` false, so it takes neither, and so does the stray (by tag), while the bogged, parched, wither skeleton and a zombie freeze.
#[test]
#[ignore = "daily"]
fn a_skeleton_never_freezes() {
    crate::mobs::world::with_prepared_built_test_world(
        &[],
        |world, registry| {
            let stone = registry.default_state("minecraft:stone").unwrap();
            let snow = registry.default_state("minecraft:powder_snow").unwrap();
            for cx in -1..1 {
                for cz in -1..1 {
                    world
                        .chunks
                        .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                }
            }
            for x in -4..4 {
                for z in -4..4 {
                    world.set(x, 63, z, stone).unwrap();
                }
            }
            // The mob stands in this block.
            world.set(0, 64, 0, snow).unwrap();
        },
        |w, types| {
            let frozen_with = |id: &str, ticks_frozen: i32, body: Option<&str>| {
                let kind = Arc::new(types.types[id].clone());
                let mut m = Mob::new(kind, 0.0);
                let mut base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.5, 64.0, 0.5));
                let mut synced = MobSyncedWork::for_mob(&m, None);
                synced.set_ticks_frozen(ticks_frozen);
                m.extra.set_body(body.map(Into::into));
                // The freeze damage falls on a tick that is a multiple of 40.
                base.tick_count = 40;
                let start = synced.health();
                // The block walk's FREEZE effect for the snow it stands in, followed by aiStep's freezing check.
                walk_and_freeze(
                    &mut m,
                    &mut base,
                    &mut synced,
                    w,
                    &mut crate::health::TestLevel::new(0).level(),
                    &mut Vec::new(),
                );
                (synced.ticks_frozen(), start - synced.health())
            };
            let frozen = |id: &str, ticks_frozen: i32| frozen_with(id, ticks_frozen, None);
            // Powder snow builds no frozen ticks on a skeleton, and one already frozen melts two ticks a tick instead of taking the damage a fully frozen mob takes at 140.
            for skeleton in ["minecraft:skeleton", "minecraft:stray"] {
                assert_eq!(frozen(skeleton, 0), (0, 0.0), "{skeleton}");
                assert_eq!(frozen(skeleton, 140), (138, 0.0), "{skeleton} frozen");
            }
            // The bogged, parched and wither skeleton extend AbstractSkeleton, not Skeleton, and freeze like a zombie.
            for sibling in [
                "minecraft:bogged",
                "minecraft:parched",
                "minecraft:wither_skeleton",
            ] {
                assert_eq!(frozen(sibling, 0), (1, 0.0), "{sibling}");
                assert_eq!(frozen(sibling, 139), (140, 1.0), "{sibling} frozen");
            }
            // A zombie in the same block freezes, and at 140 takes the 1.
            assert_eq!(frozen("minecraft:zombie", 139), (140, 1.0));
            // SulfurCube.canFreeze: a cube carrying a block in its body does not freeze; without one it freezes and takes the 1 like a zombie.
            assert_eq!(
                frozen_with("minecraft:sulfur_cube", 0, Some("minecraft:stone")),
                (0, 0.0)
            );
            assert_eq!(
                frozen_with("minecraft:sulfur_cube", 140, Some("minecraft:stone")),
                (138, 0.0)
            );
            assert_eq!(frozen("minecraft:sulfur_cube", 0), (1, 0.0));
            assert_eq!(frozen("minecraft:sulfur_cube", 139), (140, 1.0));
        },
    );
}
