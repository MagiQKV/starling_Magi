//! `CatSpawner.spawnCat`: the cat is created and finalized for a natural
//! spawn, then snapped to the spawn block with `snapTo(spawnPos, 0.0F, 0.0F)`,
//! so it faces yaw 0 and its facing takes no draw from the level's random.
use sunrise_core::random::RandomSource;
use sunrise_gameplay::game::game_tests::tests::server_game;
use sunrise_sim::mobs::Species;
use sunrise_sim::store::key::EntityKey;

#[test]
#[ignore = "daily"]
fn a_cat_spawner_cat_faces_south_without_a_level_draw() {
    let mut resources = None;
    let mut fixture = server_game(&mut resources);
    let game = fixture.game_mut();
    // Day zero is a full moon (brightness 1.0): all_black plus the ten
    // unconditional coats. There is no black-cat structure in this fixture.
    game.with_turn(|game, lp| {
        game.set_day_time(&lp.common.lv, 0);
        let coats = [
            "minecraft:all_black",
            "minecraft:black",
            "minecraft:british_shorthair",
            "minecraft:calico",
            "minecraft:jellie",
            "minecraft:persian",
            "minecraft:ragdoll",
            "minecraft:red",
            "minecraft:siamese",
            "minecraft:tabby",
            "minecraft:white",
        ];
        let sounds: Vec<String> = game
            .world_variants()
            .cat_sound
            .iter()
            .map(|(_, id, _)| id.to_owned())
            .collect();
        assert_eq!(sounds, ["minecraft:classic", "minecraft:royal"]);
        let sound_count = sounds.len() as i32;
        let mut level = lp.common.lv.world.random.get().clone();
        for _ in 0..8 {
            // Mob.finalizeSpawn: triangle follow-range bonus and left hand;
            // Cat.finalizeSpawn: variant and sound. A lone cat has no baby
            // chance draw, and the fixed facing adds no yaw draw.
            level.next_double();
            level.next_double();
            level.next_float();
            let coat = level.next_int_bound(coats.len() as i32).unwrap() as usize;
            let sound = level.next_int_bound(sound_count).unwrap() as usize;
            let before: Vec<EntityKey> = lp
                .common
                .lv
                .bodies
                .mobs
                .iter()
                .map(|(key, _)| key)
                .collect();
            sunrise_gameplay::cat_spawner::spawn_cat(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                [4, 100, 8],
                false,
            );
            assert_eq!(
                lp.common.lv.bodies.mobs.iter().len(),
                before.len() + 1,
                "one cat"
            );
            let variants = game.world_variants();
            let (key, cat) = lp
                .common
                .lv
                .bodies
                .mobs
                .iter()
                .find(|(key, _)| !before.contains(key))
                .expect("cat");
            let base = lp.common.lv.store.base(key).expect("cat base");
            let synced =
                sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key).expect("cat synced");
            assert_eq!(cat.species(), Species::Cat);
            assert_eq!(
                synced
                    .species()
                    .and_then(|s| s.cat_variant())
                    .and_then(|r| variants.cat.id(r)),
                Some(coats[coat])
            );
            assert_eq!(
                synced
                    .species()
                    .and_then(|s| s.cat_sound_variant())
                    .and_then(|r| variants.cat_sound.id(r)),
                Some(sounds[sound].as_str())
            );
            assert_eq!(base.yaw, 0.0);
            assert_eq!(cat.body_yaw, 0.0);
            assert_eq!(cat.head_yaw, 0.0);
            // `snapTo(BlockPos, ..)` is `Vec3.atBottomCenterOf`: x + 0.5, y, z + 0.5.
            let at = base.position();
            assert_eq!([at.x, at.y, at.z], [4.5, 100.0, 8.5]);
        }
        // Finalization draws remain, but the fixed facing adds none.
        assert_eq!(lp.common.lv.world.random.get().state(), level.state());
    });
}
