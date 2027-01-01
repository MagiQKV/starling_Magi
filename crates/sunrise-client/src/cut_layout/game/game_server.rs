#![cfg(test)]
#[cfg(test)]
pub(crate) mod nested_orb_spawn_tests {
    use sunrise_gameplay::game::server_side::ServerTurn;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

    fn orb_ids(lp: &ServerTurn) -> Vec<u32> {
        let mut ids: Vec<u32> = lp
            .common
            .lv
            .bodies
            .orbs
            .iter()
            .filter_map(|(key, _)| lp.common.lv.store.base(key))
            .filter(|base| !base.is_removed())
            .map(|base| base.id.get())
            .collect();
        ids.sort_unstable();
        ids
    }

    fn orb_age(lp: &ServerTurn, id: u32) -> i32 {
        let key = lp
            .common
            .lv
            .store
            .by_id(mod_api::EntityId::new(id).unwrap())
            .and_then(|at| at.entity_key())
            .unwrap();
        lp.common.lv.bodies.orbs.get(key).unwrap().age
    }

    #[test]
    #[ignore = "daily"]
    fn experience_pickup_keeps_nested_orbs_until_the_next_ordered_pass() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
                lp.common
                    .lv
                    .block_ticks
                    .add_empty_chunk(sunrise_core::position::ChunkPos::new(0, 0))
                    .unwrap();
                for (x, value) in [(7.5, 1), (9.5, 3), (11.5, 7)] {
                    game.add_orb(lp, [x, 80.0, 3.5], value);
                }
                let first = orb_ids(lp);
                assert_eq!(first.len(), 3);
                let middle = game.entity(lp, first[1]).unwrap();
                assert!(game.entity_discard(lp, middle));
                let mut expected = orb_ids(lp);
                assert_eq!(expected, [first[0], first[2]]);
                game.tick_experience(lp);
                game.add_orb(lp, [3.5, 80.0, 3.5], 1);
                let nested = *orb_ids(lp).last().unwrap();
                expected.push(nested);
                assert_eq!(lp.common.lv.bodies.orbs.iter().len(), 3);
                assert_eq!(orb_ids(lp), expected);
                assert_eq!(orb_age(lp, nested), 0);
                lp.lv.chunk_ticking.tickets.update(None);
                game.tick_entities_walk(lp, true).unwrap();
                assert_eq!(orb_age(lp, nested), 1);
                assert_eq!(orb_ids(lp), expected);
            });
        });
    }
}
