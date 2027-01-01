//! `CauldronInteractions.isUnderWater` asks the *fluid state* above the cauldron
//! (`FluidTags.WATER`), not the block's name: a waterlogged slab, kelp, seagrass
//! or a bubble column is water above it, so a lava or powder snow bucket on the
//! cauldron there is `InteractionResult.CONSUME` (nothing happens) instead of
//! filling it.
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_core::position::ChunkPos;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_sim::motion::PlayerMotion;

fn game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> sunrise_gameplay::game::game_tests::tests::TestServerGame<'a> {
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(resources);
    fixture.game_mut().with_turn(|game, lp| {
        game.build_registries();
        game.set_allow_commands(true);
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        lp.common
            .lv
            .block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(game.run_command(lp, "forceload add 0 0"));
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(8.5, 101.0, 8.5)));
        lp.common.pl.selected = 0;
        game.set_mode_id(lp, 0);
    });
    fixture
}

fn name(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    at: [i32; 3],
) -> String {
    let state = lp.common.lv.world.block(at[0], at[1], at[2]);
    game.pack
        .assets
        .registry
        .state(state)
        .unwrap()
        .name
        .to_string()
}

fn held(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> Option<String> {
    lp.common.pl.inventory[0]
        .as_ref()
        .map(|s| s.item.to_string())
}

/// Run `command`, reporting what it said when it failed.
fn command(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    command: &str,
) {
    game.server.chat_capture = Some(Vec::new());
    let ok = game.run_command(lp, command);
    let said = game.server.chat_capture.take().unwrap_or_default();
    assert!(
        ok,
        "{command}: {}",
        said.iter()
            .map(sunrise_game_data::text::Text::plain)
            .collect::<String>()
    );
}

/// `setblock`, skipped when the cell already holds a block of that name
/// (`setblock` reports failure when the state would not change).
fn set(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    at: [i32; 3],
    block: &str,
) {
    let want = block.split('[').next().unwrap();
    if name(game, lp, at) != want {
        command(
            game,
            lp,
            &format!("setblock {} {} {} {block}", at[0], at[1], at[2]),
        );
    }
}

/// Empty `bucket` onto the empty cauldron at 8 100 8, with `above` in the cell
/// over it; the outcome and cauldron's state afterwards.
fn click_under(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    above: &str,
    bucket: &str,
) -> (sunrise_sim::cauldron::Outcome, String) {
    set(game, lp, [8, 100, 8], "minecraft:cauldron");
    set(game, lp, [8, 101, 8], above);
    lp.common.pl.inventory[0] = Some(ItemStack::new(bucket, 1));
    let outcome = game.use_on_cauldron(lp, [8, 100, 8]).unwrap();
    (outcome, name(game, lp, [8, 100, 8]))
}

#[test]
#[ignore = "daily"]
fn a_cauldron_under_water_swallows_a_lava_or_powder_snow_bucket() {
    use sunrise_sim::cauldron::Outcome;
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        for (bucket, filled) in [
            ("minecraft:lava_bucket", "minecraft:lava_cauldron"),
            (
                "minecraft:powder_snow_bucket",
                "minecraft:powder_snow_cauldron",
            ),
        ] {
            // `getFluidState(pos.above()).is(FluidTags.WATER)`: the fluid, so these
            // are all water above the cauldron even though the block is not water.
            for above in [
                "minecraft:water",
                "minecraft:oak_slab[type=bottom,waterlogged=true]",
                "minecraft:oak_stairs[waterlogged=true]",
                "minecraft:kelp",
                "minecraft:seagrass",
                "minecraft:bubble_column",
            ] {
                let (outcome, got) = click_under(game, lp, above, bucket);
                assert_eq!(outcome, Outcome::Consume, "{bucket} under {above}");
                assert_eq!(got, "minecraft:cauldron", "{bucket} under {above}");
                assert_eq!(held(&*game, lp).as_deref(), Some(bucket), "under {above}");
            }
            // Air and lava are not water, so the bucket empties into the cauldron.
            for above in ["minecraft:air", "minecraft:lava"] {
                let (outcome, got) = click_under(game, lp, above, bucket);
                assert_eq!(outcome, Outcome::Success, "{bucket} under {above}");
                assert_eq!(got, filled, "{bucket} under {above}");
                assert_eq!(held(&*game, lp).as_deref(), Some("minecraft:bucket"));
            }
        }
    })
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
