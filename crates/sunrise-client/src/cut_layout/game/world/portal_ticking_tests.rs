//! `Entity.handlePortal` runs in the entity's own tick, and `ServerLevel.tick`
//! ticks only the entities in entity-ticking chunks: past the simulation
//! distance a mob in a nether portal doesn't cross, and a mob cooling down
//! from one keeps its cooldown until it ticks again.

use mod_api::EntityId;
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::Mob;
use sunrise_sim::nether_portal::ENTITY_DELAY;
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::key::EntityKey;

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

#[test]
#[ignore = "daily"]
fn mobs_past_the_simulation_distance_neither_enter_portals_nor_cool_down() {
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
            let portal = registry.default_state("minecraft:nether_portal").unwrap();
            let zombie = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            // The player in chunk (0, 0); chunk (2, 0) is inside the simulation
            // distance, chunk (8, 0) loaded and in view but past it. In each, one
            // zombie stands in a portal (z 8) and one on stone, cooling down (z 12).
            lp.common
                .pl
                .player
                .set_live(sunrise_sim::motion::PlayerMotion::new(
                    game.motion,
                    Vec3::new(8.5, 65.0, 8.5),
                ));
            for (cx, x, in_portal, cooling) in [(2, 40, 1, 3), (8, 136, 2, 4)] {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((cx, 0), Arc::new(Chunk::empty(cx, 0)));
                lp.common.load_ticking_neighbourhood(cx, 0);
                for z in [8, 12] {
                    lp.common.lv.world.set(x, 63, z, stone).unwrap();
                }
                lp.common.lv.world.set(x, 64, 8, portal).unwrap();
                lp.common.lv.world.set(x, 65, 8, portal).unwrap();
                let at = |z: f64| Vec3::new(f64::from(x) + 0.5, 64.0, z);
                let mob = Mob::new(zombie.clone(), 0.0);
                let base = EntityBase::new(
                    EntityId::new(in_portal).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, in_portal as i32],
                    at(8.5),
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, base, ColdBase::new(), mob);
                let mob = Mob::new(zombie.clone(), 0.0);
                let base = EntityBase::new(
                    EntityId::new(cooling).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, cooling as i32],
                    at(12.5),
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, base, ColdBase::new(), mob);
                game.set_portal_cooldown(lp, cooling);
            }
            game.update_chunk_tickets(lp);
            let ticking = game.entity_ticking_area(lp);
            assert!(ticking(40, 8), "chunk (2, 0) ticks entities");
            assert!(
                !ticking(136, 8),
                "chunk (8, 0) is past the simulation distance"
            );
            for _ in 0..3 {
                game.handle_entity_portals(lp);
                game.find_entity_portals(lp);
            }
            let state = |id| lp.lv.portal_states.entities.get(&id);
            let here =
                |id| entity_key(lp, id).is_some_and(|key| lp.common.lv.bodies.mobs.contains(key));
            // A mob crosses a nether portal at once: the ticking zombie has gone.
            assert!(!here(1), "the ticking zombie went through its portal");
            assert!(here(2), "the far zombie is still here");
            assert!(
                state(2).is_none(),
                "the far zombie never entered its portal"
            );
            assert_eq!(state(3).map(|s| s.cooldown), Some(ENTITY_DELAY - 3));
            assert_eq!(state(4).map(|s| s.cooldown), Some(ENTITY_DELAY));
        });
    });
}
