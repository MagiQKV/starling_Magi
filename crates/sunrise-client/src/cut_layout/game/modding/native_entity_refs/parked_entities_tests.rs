//! Tests `LevelRef::visit_entities_in_parked` and parked `EntityRef` moves and removals.
use super::tests::{prepare_entity_ticking_neighborhood, with_game};
use core::ops::ControlFlow;
use mod_api::{EntityRef, LevelReadError};
use sunrise_core::geometry::Vec3;
use sunrise_core::position::ChunkPos;
use sunrise_gameplay_common::game::Dim;

/// The ids of the dropped items whose UUID ends in `last`, in the level in place.
fn items_with_uuid(game: &sunrise_gameplay::game::ServerGame<'_>, last: i32) -> Vec<u32> {
    game.entities
        .dropped
        .iter()
        .filter(|e| game.persist.uuids.get(&e.core.id) == Some(&[7, 0, 0, last]))
        .map(|e| e.core.id)
        .collect()
}

/// Lists parked Nether items from the Overworld, moves one in, and removes the rest.
#[test]
#[ignore = "daily"]
fn a_hook_lists_a_parked_levels_entities_and_moves_them_into_the_level_in_place() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.build_registries();
        for (uuid, x) in [(1, 8.5), (2, 9.5), (3, 10.5)] {
            assert!(game.as_console(|game| game.run_command(&format!(
                "execute in minecraft:the_nether run summon item {x} 70 8.5 {{UUID:[I;7,0,0,{uuid}],Item:{{id:\"minecraft:diamond\",count:7}},NoGravity:1b}}"
            ))));
        }
        let back = game.enter_command_level(Dim::Nether).unwrap();
        prepare_entity_ticking_neighborhood(game, ChunkPos::new(0, 0));
        game.enter_command_level(back);
        assert_eq!(game.dim, Dim::Overworld);
        prepare_entity_ticking_neighborhood(game, ChunkPos::new(0, 0));
        let nether = game.level("minecraft:the_nether").unwrap();
        let (min, max) = ([0.0, 60.0, 0.0], [16.0, 80.0, 16.0]);
        assert!(game.as_console(|game| game.run_command(
            "summon item 8.5 70 8.5 {UUID:[I;7,0,0,4],Item:{id:\"minecraft:diamond\",count:1}}"
        )));
        let original = items_with_uuid(game, 4);
        assert_eq!(original.len(), 1);
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            nether.visit_entities_in_parked(game, min, max, &mut |_, _| {
                panic!("parked visitor panic")
            })
        }))
        .expect_err("the visitor's panic must propagate");
        assert_eq!(panic.downcast_ref::<&str>(), Some(&"parked visitor panic"));
        assert_eq!(game.dim, Dim::Overworld);
        assert_eq!(items_with_uuid(game, 4), original);

        let visit = |game: &mut sunrise_gameplay::game::ServerGame<'_>| {
            let mut found: Vec<(EntityRef, [f64; 3])> = Vec::new();
            let done = nether.visit_entities_in_parked(game, min, max, &mut |entity, at| {
                found.push((entity, at));
                ControlFlow::Continue(())
            });
            assert_eq!(done, Ok(ControlFlow::Continue(())));
            assert_eq!(game.dim, Dim::Overworld);
            found
        };

        let found = visit(game);
        let [(first, first_at), (second, second_at), (third, _)] = found[..] else {
            panic!("the Nether's box holds all three items: {found:?}");
        };
        assert_eq!((first_at, second_at), ([8.5, 70.0, 8.5], [9.5, 70.0, 8.5]));
        assert_eq!(
            game.level_visit_entities_in(nether, min, max, &mut |_| ControlFlow::Continue(())),
            Err(LevelReadError::Unavailable)
        );

        assert!(first.teleport_to_level(game, "minecraft:overworld", [2.5, 80.0, 2.5], None));
        assert_eq!(game.dim, Dim::Overworld);
        let [moved] = items_with_uuid(game, 1)[..] else {
            panic!("the Overworld holds the moved item once");
        };
        let item = game
            .entities
            .dropped
            .iter()
            .find(|e| e.core.id == moved)
            .unwrap();
        assert_eq!(
            (&*item.stack.item, item.stack.count),
            ("minecraft:diamond", 7)
        );
        assert_eq!(item.core.position, Vec3::new(2.5, 80.0, 2.5));
        assert!(!first.teleport_to_level(game, "minecraft:overworld", [2.5, 80.0, 2.5], None));

        assert!(second.discard(game));
        assert!(!second.discard(game));
        assert_eq!(game.dim, Dim::Overworld);
        assert!(third.remove(game, mod_api::RemovalReason::Discarded));
        assert!(!third.remove(game, mod_api::RemovalReason::Discarded));
        assert!(visit(game).is_empty());
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
