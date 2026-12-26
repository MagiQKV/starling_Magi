#![cfg(test)]
#[cfg(test)]
pub(crate) mod nested_orb_spawn_tests {

    #[test]
    #[ignore = "daily"]
    fn experience_pickup_keeps_nested_orbs_until_the_next_ordered_pass() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
            );
            game.block_ticks
                .add_empty_chunk(sunrise_core::position::ChunkPos::new(0, 0))
                .unwrap();
            for (x, value) in [(7.5, 1), (9.5, 3), (11.5, 7)] {
                game.add_orb([x, 80.0, 3.5], value);
            }
            let _ = game.entities.orbs.remove(1);
            let mut expected: Vec<_> = game
                .entities
                .orbs
                .iter()
                .map(|o| (o.core.id, o.core.join))
                .collect();
            sunrise_gameplay::game::entity_server::taken_pass_tests::with_spawn(
                |g| g.add_orb([3.5, 80.0, 3.5], 1),
                || game.tick_experience(),
            );
            assert_eq!(game.entities.orbs.len(), 3);
            let join = game.entities.orbs[2].core.join;
            expected.push((game.entities.orbs[2].core.id, join));
            assert_eq!(
                game.entities
                    .orbs
                    .iter()
                    .map(|o| (o.core.id, o.core.join))
                    .collect::<Vec<_>>(),
                expected
            );
            assert_eq!(game.entities.orbs[2].age, 0);
            game.server.ordered.late_from = sunrise_sim::join_seq::JoinSeq::MAX;
            game.server.chunk_ticking.tickets.update(None);
            game.begin_ordered_ticks();
            game.run_ordered_ticks(sunrise_sim::join_seq::JoinSeq::MAX, false)
                .unwrap();
            let spawned = game
                .entities
                .orbs
                .iter()
                .find(|o| o.core.join == join)
                .unwrap();
            assert_eq!(spawned.age, 1);
            assert_eq!(
                game.entities
                    .orbs
                    .iter()
                    .map(|o| (o.core.id, o.core.join))
                    .collect::<Vec<_>>(),
                expected
            );
        });
    }
}
