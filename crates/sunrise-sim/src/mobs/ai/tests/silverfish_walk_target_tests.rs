use super::*;
use crate::mobs::world::with_prepared_built_test_world;

/// `Silverfish.getWalkTargetValue`: a block standing on an infested host (a stone-family block) is worth 10, and everywhere else falls through to the monster's light value. Sunrise treated stone like any other block, so a silverfish had no reason to walk back into the wall.
#[test]
#[ignore = "daily"]
fn a_silverfish_prefers_a_block_on_an_infested_host() {
    let build = |world: &mut crate::world::World,
                 registry: &sunrise_world::registry::BlockRegistry| {
        let stone = registry.default_state("minecraft:stone").unwrap();
        let dirt = registry.default_state("minecraft:dirt").unwrap();
        for cx in -1..1 {
            for cz in -1..1 {
                world.chunks.insert(
                    (cx, cz),
                    std::sync::Arc::new(crate::chunk::Chunk::empty(cx, cz)),
                );
            }
        }
        for x in -4..4 {
            for z in -4..4 {
                world.set(x, 64, z, stone).unwrap();
            }
        }
        world.set(2, 64, 0, dirt).unwrap();
    };
    with_prepared_built_test_world(&[], build, |w, types| {
        let m = Mob::new(
            std::sync::Arc::new(types.types["minecraft:silverfish"].clone()),
            0.0,
        );
        let base = crate::mobs::living::test_base(&m, 1, Vec3::ZERO);
        assert_eq!(
            walk_target_value(&m, &base, w, [0, 65, 0]),
            10.0,
            "standing on stone"
        );
        let dirt = walk_target_value(&m, &base, w, [2, 65, 0]);
        assert!(dirt < 10.0, "standing on dirt falls through, got {dirt}");
    });
}
