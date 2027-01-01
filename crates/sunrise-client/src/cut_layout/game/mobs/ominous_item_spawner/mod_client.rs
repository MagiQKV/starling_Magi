#![cfg(test)]
#[cfg(test)]
mod client_clock_tests {
    #[test]
    #[ignore = "daily"]
    fn client_spawner_clock_advances() {
        use mod_api::__private::entity_types as vt;
        use sunrise_client_gameplay::game::client_side::replicas::ReplicaColumn;
        use sunrise_core::geometry::{Aabb, Vec3};
        use sunrise_sim::store::family::Family;
        sunrise_client_gameplay::game::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                let at = Vec3::new(1.0, 80.0, 1.0);
                let key = game.admit_object_replica(
                    lp,
                    701,
                    vt::OMINOUS_ITEM_SPAWNER,
                    at,
                    [0.0; 2],
                    Aabb::new(at, at),
                );
                game.add_remote_ominous_item_spawner(&mut lp.common, key);
                game.client
                    .replicas
                    .finish_placement(key, ReplicaColumn::Body(Family::OminousSpawner))
                    .unwrap();
                game.tick_remote_ominous_item_spawners(lp);
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .ominous_spawners
                        .iter()
                        .next()
                        .unwrap()
                        .1
                        .tick_count,
                    1
                );
            });
        });
    }
}
