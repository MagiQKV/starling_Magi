#![cfg(test)]
#[cfg(test)]
pub(crate) mod tests {

    /// `Entity.getOnPos(1.0E-5F)` keeps a fence's, a wall's or a fence gate's
    /// own cell while the feet rest on its 1.5-block collision; on a full block
    /// it is the block below the feet. Reading 0.2 below the feet, as the dust
    /// used to, lands in air on all three.
    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn the_ground_of_a_breeze_is_the_fence_wall_or_gate_it_stands_on() {
        let mut resources = None;
        {
            let mut game = game_with_breeze(&mut resources, Vec3::new(8.5, 65.5, 8.5));
            game.with_here(|game, lp| {
                let registry = game.pack.assets.registry;
                let stone = registry.default_state("minecraft:stone").unwrap();
                lp.common.lv.world.set(8, 63, 8, stone).unwrap();
                for name in [
                    "minecraft:oak_fence",
                    "minecraft:cobblestone_wall",
                    "minecraft:oak_fence_gate",
                ] {
                    let state = registry.default_state(name).unwrap();
                    lp.common.lv.world.set(8, 64, 8, state).unwrap();
                    retain_breeze_ground(game, lp);
                    assert_eq!(
                        game.breeze_ground(
                            &lp.common,
                            lp.common.lv.bodies.mobs.get(breeze_key(lp)).unwrap(),
                            lp.common.lv.store.base(breeze_key(lp)).unwrap(),
                        ),
                        ([8, 64, 8], state),
                        "{name}"
                    );
                }
                // Replacing the shape between moves doesn't select a new support.
                lp.common.lv.world.set(8, 64, 8, stone).unwrap();
                assert_eq!(
                    game.breeze_ground(
                        &lp.common,
                        lp.common.lv.bodies.mobs.get(breeze_key(lp)).unwrap(),
                        lp.common.lv.store.base(breeze_key(lp)).unwrap(),
                    ),
                    ([8, 64, 8], stone)
                );
            });
        }
        // The same breeze on the full block's top reads that block.
        let mut game = game_with_breeze(&mut resources, Vec3::new(8.5, 65.0, 8.5));
        game.with_here(|game, lp| {
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            lp.common.lv.world.set(8, 64, 8, stone).unwrap();
            retain_breeze_ground(game, lp);
            assert_eq!(
                game.breeze_ground(
                    &lp.common,
                    lp.common.lv.bodies.mobs.get(breeze_key(lp)).unwrap(),
                    lp.common.lv.store.base(breeze_key(lp)).unwrap(),
                ),
                ([8, 64, 8], stone)
            );
        });
    }

    #[cfg(feature = "client")]
    use sunrise_core::geometry::Vec3;
    #[cfg(feature = "client")]
    use sunrise_core::random::LegacyRandom;
    #[cfg(feature = "client")]
    use sunrise_gameplay_common::game::entity::Entity;

    #[cfg(feature = "client")]
    #[allow(unused_imports)]
    pub(crate) use {
        crate::game::client_side::breezes_client::tests::game_with_breeze,
        sunrise_client_gameplay::game::client_side::breezes_client::tests::made_block_particles,
    };

    /// The store key of the breeze `game_with_breeze` admits (wire id 13001).
    #[cfg(feature = "client")]
    fn breeze_key(
        lp: &sunrise_client_gameplay::game::ClientTurn,
    ) -> sunrise_sim::store::key::EntityKey {
        lp.common
            .lv
            .store
            .by_id(mod_api::EntityId::new(13001).unwrap())
            .and_then(|occupant| occupant.entity_key())
            .unwrap()
    }

    /// Runs the breeze's retained-ground update against its current base and world.
    #[cfg(feature = "client")]
    fn retain_breeze_ground(
        game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
        lp: &mut sunrise_client_gameplay::game::ClientTurn,
    ) {
        use sunrise_gameplay_common::game::{Side, SideGame};
        let (common, side) = SideGame::common_and_state_mut(game);
        let items = match (&common.server_items, Side::world_tables(side)) {
            (Some(items), _) => &**items,
            (None, Some(tables)) => &tables.items,
            (None, None) => common.res.items(),
        };
        let key = breeze_key(lp);
        let lv = &mut lp.common.lv;
        let mut base = *lv.store.base(key).unwrap();
        let synced = sunrise_sim::mobs::mob_synced_ref(&lv.store, key).unwrap();
        let mob = lv.bodies.mobs.get_mut(key).unwrap();
        let _ = sunrise_sim::mobs::turn::MobEntityMut { mob, synced }.update_retained_ground(
            &mut base,
            &lv.world,
            common.collision,
            &items.entity_type_tags,
            true,
            None,
        );
    }

    /// A breeze standing on a fence rests its feet at 64 + 1.5, where its own
    /// cell is air: `Breeze.emitGroundParticles` asks `getBlockStateOn` for the
    /// supporting block, so the crumbs are the fence's. Every one of them is
    /// made by the particle's own generator (`Particle.random`), so the
    /// client level's random is where it was before the tick.
    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn the_dust_of_a_breeze_on_a_fence_keeps_the_client_level_random() {
        let mut resources = None;
        let mut game = game_with_breeze(&mut resources, Vec3::new(8.5, 65.5, 8.5));
        game.with_here(|game, lp| {
            let registry = &game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let fence = registry.default_state("minecraft:oak_fence").unwrap();
            lp.common.lv.world.set(8, 63, 8, stone).unwrap();
            lp.common.lv.world.set(8, 64, 8, fence).unwrap();
            retain_breeze_ground(game, lp);
            let key = breeze_key(lp);
            assert_eq!(
                game.breeze_ground(
                    &lp.common,
                    lp.common.lv.bodies.mobs.get(key).unwrap(),
                    lp.common.lv.store.base(key).unwrap(),
                ),
                ([8, 64, 8], fence),
                "the feet's own cell is air; the fence is what holds them up"
            );
            *lp.common.lv.world.random.get_mut() =
                sunrise_core::random::LevelRandom::for_level(LegacyRandom::new(1234));
            let level = lp.common.lv.world.random.get().state();

            game.tick_breeze_effects(lp);

            assert_eq!(
                made_block_particles(game),
                1,
                "vanilla emits one crumb of the fence the breeze stands on"
            );
            assert_eq!(
                lp.common.lv.world.random.get().state(),
                level,
                "the crumb's constructor draws belong to the particle, not the level"
            );
        });
    }

    /// The control: a breeze standing on a full block's top also crumbles it,
    /// and its constructor's draws still leave the client level's random alone.
    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn the_dust_of_a_breeze_on_a_full_block_keeps_the_client_level_random() {
        let mut resources = None;
        let mut game = game_with_breeze(&mut resources, Vec3::new(8.5, 64.0, 8.5));
        game.with_here(|game, lp| {
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            lp.common.lv.world.set(8, 63, 8, stone).unwrap();
            retain_breeze_ground(game, lp);
            *lp.common.lv.world.random.get_mut() =
                sunrise_core::random::LevelRandom::for_level(LegacyRandom::new(1234));
            let level = lp.common.lv.world.random.get().state();

            game.tick_breeze_effects(lp);

            assert_eq!(
                lp.common.lv.world.random.get().state(),
                level,
                "the crumb's constructor draws belong to the particle, not the level"
            );
            assert_eq!(made_block_particles(game), 1);
        });
    }
}
