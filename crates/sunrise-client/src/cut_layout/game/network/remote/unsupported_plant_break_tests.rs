// A predicted break next to plants that can't survive where they stand, through the real client.
use crate::game::server_side::native_entity_refs::tests::with_client_game;
use std::sync::Arc;
use sunrise_client_gameplay::game::client_side::remote_client::session_state::RemoteDimensionEntry;
use sunrise_gameplay_common::game::native_hooks::with_property;
use sunrise_gameplay_common::game::remote::{C, Chunk, play};

/// A short grass on a grass block is broken, with plants around it that a 26.3 server would not
/// let stand: a short grass and a tall grass's lower half on green wool, a blue orchid on clay, and
/// a tall grass's lower half on top of the broken plant. Each turns to air on a shape update
/// (`VegetationBlock.updateShape`, `DoublePlantBlock.updateShape`), and the client's break reaches
/// the three next to it (`MultiPlayerGameMode.destroyBlock`: `Level.setBlock` with flags 11). On a
/// client `Block.updateOrDestroy` destroys nothing (`!level.isClientSide()`), so the prediction
/// removes the broken plant alone. The server then refuses the break: it sends the plant back and
/// acknowledges the sequence, and the world is as it was.
#[test]
#[ignore = "daily"]
fn a_predicted_break_leaves_the_unsupported_plants_around_it() {
    with_client_game(|game| {
        game.with_here(|game, lp| {
            let (client, _server) = sunrise_protocol::connection::Pipe::pair();
            game.connect_local(lp, client, "UnsupportedPlantBreak")
                .unwrap();
            let spawn = play::SpawnInfo {
                dimension_type: 0,
                dimension: "minecraft:overworld".into(),
                seed: 0,
                game_type: 0,
                previous_game_type: None,
                debug: false,
                flat: true,
                last_death: None,
                portal_cooldown: 0,
                sea_level: 63,
            };
            game.enter_remote_dimension(
                lp,
                &spawn,
                RemoteDimensionEntry::Login,
                sunrise_client::level_loading::Reason::Other,
            );
            game.client.remote.as_mut().unwrap().logged_in = true;
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let registry = &game.pack.assets.registry;
            let named = |name: &str| registry.default_state(name).unwrap();
            let tall = named("minecraft:tall_grass");
            let lower = with_property(registry, tall, "half", "lower").unwrap();
            let (grass, wool, clay) = (
                named("minecraft:grass_block"),
                named("minecraft:green_wool"),
                named("minecraft:clay"),
            );
            let (short, orchid) = (
                named("minecraft:short_grass"),
                named("minecraft:blue_orchid"),
            );
            let target = [5, 64, 5];
            let put = [
                ([5, 63, 5], grass),
                (target, short),
                ([5, 65, 5], lower),
                ([6, 63, 5], wool),
                ([6, 64, 5], short),
                ([7, 63, 5], wool),
                ([7, 64, 5], lower),
                ([5, 63, 6], clay),
                ([5, 64, 6], orchid),
            ];
            for &([x, y, z], state) in &put {
                lp.common.lv.world.set(x, y, z, state).unwrap();
            }
            let changed = |_game: &sunrise_client_gameplay::game::ClientGame<'_>,
                           lp: &sunrise_client_gameplay::game::ClientTurn|
             -> Vec<[i32; 3]> {
                (put.iter())
                    .filter(|&&([x, y, z], state)| lp.common.lv.world.block(x, y, z) != state)
                    .map(|&(pos, _)| pos)
                    .collect()
            };

            game.predict_break(lp, target, short, 7);
            assert_eq!(
                changed(game, lp),
                [target],
                "the prediction takes the broken plant only"
            );

            game.handle_packet(
                lp,
                C::BlockUpdate(play::BlockUpdate {
                    pos: target,
                    state: short.0 as i32,
                }),
            )
            .unwrap();
            game.handle_packet(
                lp,
                C::BlockChangedAck(play::BlockChangedAck { sequence: 7 }),
            )
            .unwrap();
            assert_eq!(
                changed(game, lp),
                Vec::<[i32; 3]>::new(),
                "the refused break leaves the world as it was"
            );
        });
    });
}
