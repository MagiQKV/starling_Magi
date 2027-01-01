#![cfg(test)]

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use sunrise_core::{geometry::Vec3, random::RandomSource};
    use sunrise_gameplay::game::ServerGame;
    use sunrise_gameplay::game::game_tests::tests::server_game;
    use sunrise_gameplay::game::server_side::ServerTurn;
    use sunrise_gameplay::game::server_side::ahead::{AHEAD, ItemBody, Moves, TAKEN};
    use sunrise_gameplay_common::game::GameGameExt1;
    use sunrise_gameplay_common::game::collision_source::CollisionSourceGameExt1;
    use sunrise_items::items::ItemStack;
    use sunrise_level::chunk::Chunk;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    };

    fn spawn(
        game: &mut ServerGame<'_>,
        lp: &mut ServerTurn,
        stack: ItemStack,
        at: [f64; 3],
        velocity: [f64; 3],
        pickup_delay: i32,
    ) -> u32 {
        game.spawn_item(lp, stack, at, velocity, pickup_delay);
        game.server.next_entity
    }

    fn bodies(lp: &ServerTurn) -> Vec<ItemBody> {
        let store = &lp.common.lv.store;
        lp.common
            .lv
            .bodies
            .items
            .iter()
            .map(|(key, item)| {
                let random = store.cold(key).unwrap().random.as_ref().unwrap();
                let mut body = ItemBody::new(item, store.base(key).unwrap(), random);
                body.ticks = 39;
                body
            })
            .collect()
    }

    /// Moves worked out ahead, taken at their turns, leave the items and the level's random as each turn's own move would.
    #[test]
    #[ignore = "daily"]
    fn moves_worked_out_ahead_match_those_made_at_each_turn() {
        let mut resources = None;
        let mut fixture = server_game(&mut resources);
        let game = fixture.game_mut();
        let feet = sunrise_core::geometry::Vec3::new(8.5, 70.0, 8.5);
        game.with_turn(|game, lp| {
            lp.common
                .pl
                .player
                .set_live(sunrise_sim::motion::PlayerMotion::new(game.motion, feet));
            // `ChunkMap.prepareEntityTickingChunk`: the chunks within 2 are loaded too.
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
            lp.common.lv.border.set_center([8.0, 8.0]).unwrap();
            lp.common.lv.border.set_size(16.0).unwrap();
            let registry = game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let water = registry.default_state("minecraft:water").unwrap();
            let mut escaping = Vec::new();
            for x in 0..16 {
                for z in 0..16 {
                    let (fx, fz) = (f64::from(x) + 0.5, f64::from(z) + 0.5);
                    let stack = |count| ItemStack::new("minecraft:stone", count);
                    match (x + z) % 5 {
                        0 => {
                            lp.common.lv.world.set(x, 65, z, stone).unwrap();
                            escaping.push(spawn(game, lp, stack(1), [fx, 65.3, fz], [0.0; 3], 10));
                        }
                        1 => {
                            lp.common.lv.world.set(x, 65, z, water).unwrap();
                            spawn(game, lp, stack(1), [fx, 65.5, fz], [0.0; 3], 10);
                        }
                        2 => {
                            spawn(game, lp, stack(1), [fx, 66.0, fz], [0.0; 3], 0);
                            spawn(game, lp, stack(5), [fx, 66.0, fz], [0.0; 3], 0);
                        }
                        _ => {
                            spawn(game, lp, stack(1), [fx, 67.0, fz], [0.1, 0.2, -0.1], 10);
                        }
                    }
                }
            }
            // Real solid-entity boxes: one item is caught inside the boat, another falls onto its top.
            game.server.next_entity += 1;
            let boat_id = game.server.next_entity;
            let boat_at = Vec3::new(8.5, 80.0, 8.5);
            let boat = sunrise_gameplay_common::game::boats_common::Boat::new(
                Arc::from("oak"),
                boat_at,
                0.0,
            );
            let boat_top = boat.bounds_at(boat_at).max_position().y;
            game.admit_new_boat(
                lp,
                EntityBase::new(
                    mod_api::EntityId::new(boat_id).unwrap(),
                    mod_api::__private::entity_types::OAK_BOAT,
                    [0, 0, 0, boat_id as i32],
                    boat_at,
                    DEFAULT_MAX_AIR,
                ),
                ColdBase::new(),
                boat,
            );
            let caught = spawn(
                game,
                lp,
                ItemStack::new("minecraft:iron_ingot", 1),
                [8.5, 80.2, 8.5],
                [0.0; 3],
                10,
            );
            escaping.push(caught);
            let landing = spawn(
                game,
                lp,
                ItemStack::new("minecraft:gold_ingot", 1),
                [8.5, 81.0, 8.5],
                [0.0, -1.0, 0.0],
                10,
            );
            // The border cuts the box even though the centre is still inside it.
            let border = spawn(
                game,
                lp,
                ItemStack::new("minecraft:diamond", 1),
                [15.99, 80.0, 8.5],
                [0.0; 3],
                10,
            );
            escaping.push(border);
            let boxes = game.entity_collisions(
                lp,
                sunrise_gameplay_common::game::collision_source::Mover::Passive,
            );
            let items = bodies(lp);
            let random = format!("{:?}", lp.common.lv.world.random.get());
            for id in [caught, border] {
                let item = items.iter().find(|i| i.id == id).unwrap();
                assert!(item.item.inside_block(
                    item.id,
                    item.pos,
                    &lp.common.lv.world,
                    game.collision,
                    &boxes,
                    Some(lp.common.lv.border.geometry())
                ));
                assert!(!item.item.inside_block(
                    item.id,
                    item.pos,
                    &lp.common.lv.world,
                    game.collision,
                    &[],
                    None
                ));
            }
            // Each merge-written field invalidates a prepared move without touching the item or its RNG.
            AHEAD.with(|a| a.set(Some(true)));
            let obstacles = sunrise_sim::entities::ObstacleGrid::new(boxes);
            let round = sunrise_gameplay_common::game::native_ticks::TickRound::default();
            for changed in 0..3 {
                let mut moves = Moves::work_out(lp, &*game, &items, &obstacles, &round, |_| true);
                let mut item = items[0].clone();
                match changed {
                    0 => item.item.stack.count += 1,
                    1 => item.item.age += 1,
                    _ => item.item.pickup_delay += 1,
                }
                let before = format!("{item:?}");
                assert!(
                    moves
                        .take(0, &mut item, lp.common.lv.world.revision, |_| {
                            panic!("invalidated move was verified")
                        })
                        .is_none()
                );
                assert_eq!(format!("{item:?}"), before);
            }
            TAKEN.with(|t| t.set((0, 0)));
            let mut moves = Moves::work_out(lp, &*game, &items, &obstacles, &round, |_| true);
            let mut landed = false;
            for (i, start) in items.iter().enumerate() {
                let mut item = start.clone();
                // Every sixteenth item is merged into before its turn: its move is made at its turn.
                let merged = i % 16 == 5;
                if merged {
                    item.item.stack.count += 1;
                }
                let before = format!("{item:?}");
                let taken = moves.take(i, &mut item, lp.common.lv.world.revision, |_| {
                    unreachable!("the verify mode is off")
                });
                if merged {
                    assert!(taken.is_none(), "item {} merged before its turn", item.id);
                    assert_eq!(format!("{item:?}"), before);
                    continue;
                }
                if taken.is_none() {
                    continue;
                }
                // Only an escaping item's own random advances, by exactly one float.
                let mut expected = start.random.clone();
                if escaping.contains(&item.id) {
                    expected.next_float();
                }
                assert_eq!(
                    item.random.clone().next_int(),
                    expected.next_int(),
                    "item {}",
                    item.id
                );
                if item.id == landing {
                    assert_eq!(item.pos.y, boat_top);
                    assert!(item.item.ground.on_ground);
                    landed = true;
                }
            }
            AHEAD.with(|a| a.set(None));
            assert!(landed, "the falling item's move was worked out ahead");
            assert_eq!(format!("{:?}", lp.common.lv.world.random.get()), random);
            // The path under test ran: most moves were put in place, and a merge refused some.
            let (taken, refused) = TAKEN.with(|t| t.get());
            assert!(
                taken >= 200 && refused > 0,
                "{taken} put in place, {refused} refused"
            );
            eprintln!(
                "item work-ahead proof: {} inputs, {} escaping; {taken} taken, {refused} invalidated",
                items.len(),
                escaping.len()
            );
        });
    }
}
