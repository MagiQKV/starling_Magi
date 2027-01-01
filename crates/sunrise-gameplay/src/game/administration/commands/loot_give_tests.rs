//! `LootCommand.playerGive`: `Inventory.add` of a copy per player, so overflow is discarded, unlike `/give`.
use crate::game::native_entity_refs::tests::prepare_entity_ticking_neighborhood;
use crate::game::native_guest_turn_tests::with_guests_at;
use sunrise_core::geometry::Vec3;
use sunrise_core::position::ChunkPos;
use sunrise_core::prepared_test_support::SERVER_INPUTS;
use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
use sunrise_items::items::ItemStack;
use sunrise_sim::motion::PlayerMotion;

/// An inline table of one stack of ten diamonds.
const TEN_DIAMONDS: &str = "{pools:[{rolls:1,entries:[{type:\"minecraft:item\",name:\"minecraft:diamond\",modifier:{type:\"minecraft:set_count\",count:10}}]}]}";

type Game<'a> = crate::game::ServerGame<'a>;
type Turn = crate::game::server_side::ServerTurn;

/// A survival host and two guests on loaded chunks, every inventory full of cobblestone.
fn with_full_players(test: impl FnOnce(&mut Game<'_>, &mut Turn)) {
    let root = crate::prepared_test_root::prepared_root(&[SERVER_INPUTS]);
    with_guests_at(root, |game| {
        game.with_turn(|game, lp| {
            prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
            game.set_allow_commands(true);
            game.load_server_loot();
            game.build_registries();
            let body = PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5));
            game.hold_console_body(lp, Box::new(body));
            assert!(game.run_command(lp, "gamemode survival @a"));
            assert!(game.run_command(lp, "scoreboard objectives add lg dummy"));
            fill(lp);
            for conn in [12, 13] {
                game.as_player(lp, conn, |_, lp| fill(lp)).unwrap();
            }
            test(game, lp);
        });
    });
}

fn fill(lp: &mut Turn) {
    let stone = ItemStack::new("minecraft:cobblestone", 64);
    lp.common.pl.inventory.fill(Some(stone.clone()));
    lp.common.pl.offhand = Some(stone);
}

/// The first message and the stored result of `command`.
fn run(game: &mut Game<'_>, lp: &mut Turn, command: &str) -> (Option<String>, i32) {
    assert!(game.run_command(lp, "scoreboard players set r lg 31"));
    game.server.chat_capture = Some(Vec::new());
    let _ = game.run_command(
        lp,
        &format!("execute store result score r lg run {command}"),
    );
    let said = game.server.chat_capture.take().unwrap_or_default();
    (
        said.first().map(sunrise_game_data::text::Text::plain),
        game.score
            .board
            .score("r", "lg")
            .map_or(i32::MIN, |s| s.value),
    )
}

fn diamonds(lp: &Turn) -> u32 {
    lp.common
        .pl
        .inventory
        .iter()
        .chain([&lp.common.pl.offhand])
        .flatten()
        .filter(|s| &*s.item == "minecraft:diamond")
        .map(|s| s.count)
        .sum()
}

fn item_entities(lp: &Turn) -> usize {
    lp.common.lv.bodies.items.iter().len()
}

#[test]
#[ignore = "daily"]
fn loot_give_discards_what_a_full_inventory_cannot_hold() {
    with_full_players(|game, lp| {
        let (said, result) = run(game, lp, &format!("loot give @s loot {TEN_DIAMONDS}"));
        assert_eq!(item_entities(lp), 0, "nothing is dropped");
        assert_eq!(diamonds(lp), 0);
        assert_eq!((said.as_deref(), result), (Some("Dropped 0 items"), 0));
        // `Inventory.add` consumes a creative player's overflow and reports it given.
        assert!(game.run_command(lp, "gamemode creative"));
        let (said, result) = run(game, lp, &format!("loot give @s loot {TEN_DIAMONDS}"));
        assert_eq!(item_entities(lp), 0, "nothing is dropped in creative");
        assert_eq!((said.as_deref(), result), (Some("Dropped 10 [Diamond]"), 1));
    });
}

#[test]
#[ignore = "daily"]
fn loot_give_keeps_what_fits_and_discards_the_rest() {
    with_full_players(|game, lp| {
        lp.common.pl.inventory[3] = Some(ItemStack::new("minecraft:diamond", 60));
        let (said, result) = run(game, lp, &format!("loot give @s loot {TEN_DIAMONDS}"));
        assert_eq!(item_entities(lp), 0, "nothing is dropped");
        assert_eq!(diamonds(lp), 64);
        // A partial fit is not a successful `Inventory.add`.
        assert_eq!((said.as_deref(), result), (Some("Dropped 0 items"), 0));
    });
}

#[test]
#[ignore = "daily"]
fn loot_give_offers_every_player_a_copy_and_drops_nothing() {
    with_full_players(|game, lp| {
        game.as_player(lp, 12, |_, lp| lp.common.pl.inventory[0] = None)
            .unwrap();
        game.as_player(lp, 13, |_, lp| {
            lp.common.pl.inventory[0] = Some(ItemStack::new("minecraft:diamond", 60));
        })
        .unwrap();
        let (said, result) = run(game, lp, &format!("loot give @a loot {TEN_DIAMONDS}"));
        assert_eq!(item_entities(lp), 0, "nothing is dropped");
        assert_eq!(diamonds(lp), 0, "the host was full");
        assert_eq!(game.as_player(lp, 12, |_, lp| diamonds(lp)), Some(10));
        assert_eq!(game.as_player(lp, 13, |_, lp| diamonds(lp)), Some(64));
        assert_eq!((said.as_deref(), result), (Some("Dropped 10 [Diamond]"), 1));
    });
}

#[test]
#[ignore = "daily"]
fn loot_give_resolves_its_players_even_with_no_drops() {
    with_full_players(|game, lp| {
        let (said, result) = run(game, lp, "loot give @a[name=nobody] loot {pools:[]}");
        assert_eq!((said.as_deref(), result), (Some("No player was found"), 0));
    });
}

#[test]
#[ignore = "daily"]
fn give_still_drops_what_does_not_fit() {
    with_full_players(|game, lp| {
        let (_, result) = run(game, lp, "give @s minecraft:diamond 10");
        assert_eq!(result, 1);
        assert_eq!(diamonds(lp), 0);
        assert_eq!(item_entities(lp), 1, "/give drops its overflow");
    });
}
