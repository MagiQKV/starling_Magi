//! `on_caught_fire` heard by a block Part (#3185): the listener gets the burned block's old state
//! and the face toward the fire, and what it writes through its level is in the world.
#[cfg(feature = "client")]
use mod_api::{self};
#[cfg(feature = "client")]
use mod_api::{
    BlockPart, BlockUpdateFlags, FireOddsEvent, Hooks, LevelWriteHost, OnCaughtFireEvent, Registrar,
};
#[cfg(feature = "client")]
use sunrise_core::geometry::Direction;
#[cfg(feature = "client")]
use sunrise_core::position::BlockPos;
#[cfg(feature = "client")]
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
#[cfg(feature = "client")]
use sunrise_gameplay_common::game::{GameGameExt1, SideGame};
#[cfg(feature = "client")]
use sunrise_world::{level::LevelAccess, registry::BlockStateId};

/// Wool that, burned from its west face, leaves its old state on the cell above.
#[cfg(feature = "client")]
struct Ember(std::sync::Arc<std::sync::atomic::AtomicUsize>);

#[cfg(feature = "client")]
#[mod_api::sunrise_part]
impl BlockPart for Ember {
    fn fire_odds(&self, _: mod_api::LevelSide<'_>, _: &mut FireOddsEvent) -> Option<(i32, i32)> {
        Some((0, 300))
    }
    fn on_caught_fire(&self, level: &mut dyn LevelWriteHost, event: &mut OnCaughtFireEvent) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            level.block_state([event.pos.x, event.pos.y, event.pos.z]),
            Some(event.state)
        );
        if event.face == Direction::West {
            let above = [event.pos.x, event.pos.y + 1, event.pos.z];
            level.set_block(above, event.state, BlockUpdateFlags::NONE);
        }
    }
}

#[cfg(feature = "client")]
struct EmberMod(std::sync::Arc<std::sync::atomic::AtomicUsize>);

#[cfg(feature = "client")]
#[mod_api::__subscriptions]
impl Hooks for EmberMod {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        let wool = r.block_key("minecraft:white_wool");
        r.block_part(wool, Ember(self.0.clone()));
    }
}

#[test]
#[cfg(feature = "client")]
#[ignore = "daily"]
fn a_block_part_hears_it_burned_and_writes_the_level() {
    use std::sync::Arc;
    use sunrise_level::chunk::Chunk;

    use crate::game::server_side::native_entity_refs::tests::with_client_game;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn burn<'g, G: SideGame<'g>>(
        game: &mut G,
        lp: &mut sunrise_gameplay_common::game::Turn<G::TurnSide>,
        wool: BlockStateId,
        face: Direction,
    ) -> BlockStateId {
        game.with_level(lp, |_, level, ticks| {
            level.on_caught_fire(ticks, wool, BlockPos::new(1, 64, 0), face);
        });
        lp.common.lv.world.block(1, 65, 0)
    }

    let calls = Arc::new(AtomicUsize::new(0));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "ember",
        Box::new(EmberMod(calls.clone())),
    )]
    .into();
    sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                lp.common
                    .lv
                    .block_ticks
                    .add_empty_chunk(sunrise_core::position::ChunkPos::new(0, 0))
                    .unwrap();
                let registry = game.pack.assets.registry;
                let wool = registry.default_state("minecraft:white_wool").unwrap();
                let air = registry.default_state("minecraft:air").unwrap();
                lp.common.lv.world.set(1, 64, 0, wool).unwrap();
                // The wool is still present when the notice is dispatched.
                assert_eq!(
                    burn(game, lp, wool, Direction::North),
                    air,
                    "the Part writes nothing"
                );
                assert_eq!(
                    burn(game, lp, wool, Direction::West),
                    wool,
                    "its write is in the level"
                );
                // Now burn the neighbour through the real simulation and dispatch.
                calls.store(0, Ordering::SeqCst);
                let fire = registry.default_state("minecraft:fire").unwrap();
                let rack = registry.default_state("minecraft:netherrack").unwrap();
                lp.common.lv.world.set(0, 63, 0, rack).unwrap();
                lp.common.lv.world.set(0, 64, 0, fire).unwrap();
                lp.common.lv.world.set(1, 65, 0, air).unwrap();
                game.with_level(lp, |b, level, ticks| {
                    level.rules.fire_spread_radius_around_player = -1;
                    b.scheduled_block_tick(level, ticks, BlockPos::new(0, 64, 0));
                });
                assert_ne!(lp.common.lv.world.block(1, 64, 0), wool);
                assert_eq!(lp.common.lv.world.block(1, 65, 0), wool);
                assert_eq!(calls.load(Ordering::SeqCst), 1);
            });
        });
        with_client_game(|game| {
            game.with_here(|game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                lp.common
                    .lv
                    .block_ticks
                    .add_empty_chunk(sunrise_core::position::ChunkPos::new(0, 0))
                    .unwrap();
                let registry = game.pack.assets.registry;
                let wool = registry.default_state("minecraft:white_wool").unwrap();
                let air = registry.default_state("minecraft:air").unwrap();
                lp.common.lv.world.set(1, 64, 0, wool).unwrap();
                lp.common.lv.world.set(1, 65, 0, air).unwrap();
                assert_eq!(
                    burn(game, lp, wool, Direction::West),
                    air,
                    "a client dispatches no notice"
                );
            });
        });
    });
}
