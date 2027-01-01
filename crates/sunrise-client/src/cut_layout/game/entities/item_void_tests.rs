//! `Entity.checkBelowWorld`: a dropped item is discarded below its level's
//! floor minus 64, so the Nether and the End lose one at y = -64 while the
//! Overworld keeps it down to y = -128.
use std::collections::HashSet;
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::game_tests::tests::server_game;
use sunrise_gameplay_common::game::Dim;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_sim::motion::PlayerMotion;

#[test]
#[ignore = "daily"]
fn items_fall_to_each_dimensions_own_void_floor() {
    let mut resources = None;
    let mut fixture = server_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(8.5, 70.0, 8.5)));
        for x in -2..=2 {
            for z in -2..=2 {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((x, z), Arc::new(Chunk::empty(x, z)));
            }
        }
        game.update_chunk_tickets(lp);
        assert!(game.entity_ticking_area(lp)(8, 8));
        let keys: HashSet<(i32, i32)> = [(0, 0)].into();
        for (dim, floor) in [
            (Dim::Overworld, -128.0),
            (Dim::Nether, -64.0),
            (Dim::End, -64.0),
        ] {
            game.adopt_level_dim(lp, dim).unwrap();
            lp.common.lv.world.shape = dim.shape();
            for (y, survives) in [(floor + 0.5, true), (floor - 0.5, false)] {
                let left: Vec<u32> = lp
                    .common
                    .lv
                    .bodies
                    .items
                    .iter()
                    .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
                    .collect();
                for id in left {
                    let item = game.entity(lp, id).unwrap();
                    assert!(game.entity_remove(lp, item, mod_api::RemovalReason::Discarded));
                }
                game.native_removals_flush(lp);
                game.server.ticked_entities_through = u32::MAX;
                game.spawn_item(
                    lp,
                    ItemStack::new("minecraft:stone", 1),
                    [8.5, y, 8.5],
                    [0.0, 0.0, 0.0],
                    0,
                );
                let spawned: Vec<_> = lp
                    .common
                    .lv
                    .bodies
                    .items
                    .iter()
                    .map(|(key, _)| key)
                    .collect();
                for key in spawned {
                    game.tick_item_body(lp, key).unwrap();
                }
                game.drain_entity_inside(lp);
                assert_eq!(
                    !lp.common.lv.bodies.items.is_empty(),
                    survives,
                    "{dim:?}: an item at y {y}, against the floor {floor}"
                );
                let saved = game.entity_chunks(lp, &keys, false);
                assert_eq!(
                    saved.iter().map(|(_, tags)| tags.len()).sum::<usize>() > 0,
                    survives,
                    "{dim:?}: an item at y {y} in the save"
                );
            }
        }
    })
}
