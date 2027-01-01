//! `Entity.applyEffectsFromBlocks` runs in the entity's own tick, and
//! `ServerLevel.tick` ticks only the entities in entity-ticking chunks: a mob
//! past the simulation distance presses no plate, however long it stands on it.

use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::Mob;
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;

#[test]
#[ignore = "daily"]
fn a_mob_presses_a_plate_only_inside_the_simulation_distance() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.server.settings.simulation_distance = 4;
            game.server.settings.render_distance = 12;
            let registry = game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let plate = registry
                .default_state("minecraft:stone_pressure_plate")
                .unwrap();
            let zombie = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            // The player in chunk (0, 0); a zombie on a plate in chunk (2, 0), inside
            // the simulation distance, and another in chunk (8, 0): loaded and in
            // view, but past it.
            lp.common
                .pl
                .player
                .set_live(sunrise_sim::motion::PlayerMotion::new(
                    game.motion,
                    Vec3::new(8.5, 65.0, 8.5),
                ));
            for (cx, x, id) in [(2, 40, 1), (8, 136, 2)] {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((cx, 0), Arc::new(Chunk::empty(cx, 0)));
                lp.common.load_ticking_neighbourhood(cx, 0);
                lp.common.lv.world.set(x, 63, 8, stone).unwrap();
                lp.common.lv.world.set(x, 64, 8, plate).unwrap();
                let mob = Mob::new(zombie.clone(), 0.0);
                let at = Vec3::new(f64::from(x) + 0.5, 64.0, 8.5);
                let base = EntityBase::new(
                    mod_api::EntityId::new(id).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, id as i32],
                    at,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, base, ColdBase::new(), mob);
            }
            game.update_chunk_tickets(lp);
            let ticking = game.entity_ticking_area(lp);
            assert!(ticking(40, 8), "chunk (2, 0) ticks entities");
            assert!(
                !ticking(136, 8),
                "chunk (8, 0) is past the simulation distance"
            );
            for _ in 0..3 {
                game.tick_blocks(lp).unwrap();
            }
            let powered = |_game: &sunrise_gameplay::game::ServerGame<'_>,
                           lp: &sunrise_gameplay::game::server_side::ServerTurn,
                           x: i32| {
                let state = lp.common.lv.world.block(x, 64, 8);
                registry
                    .state(state)
                    .unwrap()
                    .properties
                    .get("powered")
                    .cloned()
            };
            assert_eq!(powered(game, lp, 40).as_deref(), Some("true"));
            assert_eq!(powered(game, lp, 136).as_deref(), Some("false"));
        });
    });
}
