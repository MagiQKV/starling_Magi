//! `SignBlock.useWithoutItem`: the click it passes goes on to the item
//! (`ServerPlayerGameMode.useItemOn`'s `useWithoutItem` then `ItemStack.useOn`),
//! so an adventure player's `can_place_on` block places against the sign.
use sunrise_core::nbt::Tag;
use {
    sunrise_command::args::GameMode, sunrise_items::items::ItemStack,
    sunrise_level::containers::BlockEntity, sunrise_level::signs_data::SignData,
    sunrise_sim::mobs::Who,
};

type Posted = (&'static str, [f64; 3], Option<Who>);

/// A server's game with nobody playing, or `None` without prepared resources.
fn game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> Option<sunrise_gameplay::game::game_tests::tests::TestServerGame<'a>> {
    std::env::var_os("SUNRISE_TEST_RESOURCES")?;
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(resources);
    fixture.game_mut().with_turn(|game, lp| {
        game.build_registries();
        game.set_allow_commands(true);
        lp.common.pl.player.clear();
    });
    Some(fixture)
}

/// `stack` with a `can_place_on` component naming `block`.
fn held(name: &str, count: u32, block: &str) -> ItemStack {
    let mut stack = ItemStack::new(name, count);
    stack.data_mut().set_other(
        "minecraft:can_place_on",
        Some(Tag::compound([(
            "blocks",
            Tag::List(vec![Tag::String(block.into())]),
        )])),
    );
    stack
}

/// An adventure player (`mayBuild` false) clicks the south side of the sign
/// at [2, 4, 3] with `stack` in hand, as `Minecraft.startUseItem` does; the
/// game events the click posted.
fn click_sign(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    sign: SignData,
    stack: ItemStack,
) -> Vec<Posted> {
    let registry = game.pack.assets.registry;
    let sign_state = registry.default_state("minecraft:oak_sign").unwrap();
    lp.common.lv.world.set(2, 4, 3, sign_state).unwrap();
    lp.common
        .lv
        .world
        .set(2, 4, 4, game.common.res.facts().air)
        .unwrap();
    lp.common
        .lv
        .world
        .block_entities
        .insert((2, 4, 3), BlockEntity::Sign(sign));
    game.set_mode(lp, GameMode::Adventure);
    *game.held_mut(&mut lp.common) = Some(stack);
    sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
        .with(|events| *events.borrow_mut() = Some(Vec::new()));
    let hit = sunrise_gameplay_common::game::Hit {
        pos: [2, 4, 3],
        face: [0, 0, 1],
        point: [2.5, 4.5, 3.9],
        inside: false,
    };
    game.with_player_actor(lp, |g, lp| g.use_hand(lp, Some(&hit)))
        .unwrap();
    sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
        .with(|events| events.borrow_mut().take().unwrap())
}

/// `SignBlock.useWithoutItem` answers PASS for a sign with no click action to
/// run, that is not waxed and that a player who may not build aims at, so
/// ServerPlayerGameMode.useItemOn goes on to `ItemStack.useOn`: a
/// `can_place_on` block naming the sign places against it.
#[test]
fn an_adventure_click_on_a_sign_places_a_can_place_on_block() {
    let mut resources = None;
    let Some(mut fixture) = game(&mut resources) else {
        return;
    };
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        let planks = game
            .pack
            .assets
            .registry
            .default_state("minecraft:oak_planks")
            .unwrap();

        let events = click_sign(
            game,
            lp,
            SignData::default(),
            held("minecraft:oak_planks", 2, "minecraft:oak_sign"),
        );
        assert_eq!(
            lp.common.lv.world.block(2, 4, 4),
            planks,
            "placed against the sign"
        );
        assert_eq!(
            game.held(&lp.common).map(|s| s.count),
            Some(1),
            "one plank is used"
        );
        assert_eq!(
            events,
            vec![("minecraft:block_place", [2.5, 4.5, 4.5], Some(Who::Player))]
        );

        // `can_place_on` names another block: nothing places and nothing is used.
        let events = click_sign(
            game,
            lp,
            SignData::default(),
            held("minecraft:oak_planks", 2, "minecraft:stone"),
        );
        assert_ne!(lp.common.lv.world.block(2, 4, 4), planks, "nothing places");
        assert_eq!(
            game.held(&lp.common).map(|s| s.count),
            Some(2),
            "nothing is used"
        );
        assert!(events.is_empty(), "{events:?}");
    });
}

/// The signs whose `useWithoutItem` consumes the click keep it, so the
/// `can_place_on` block is never placed: a waxed sign (its failed-interaction
/// sound) and a sign whose side runs a click command.
#[test]
fn a_waxed_sign_or_a_click_command_keeps_the_adventure_click() {
    let mut resources = None;
    let Some(mut fixture) = game(&mut resources) else {
        return;
    };
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        let planks = game
            .pack
            .assets
            .registry
            .default_state("minecraft:oak_planks")
            .unwrap();
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();

        let waxed = SignData {
            waxed: true,
            ..SignData::default()
        };
        click_sign(
            game,
            lp,
            waxed,
            held("minecraft:oak_planks", 2, "minecraft:oak_sign"),
        );
        assert_ne!(
            lp.common.lv.world.block(2, 4, 4),
            planks,
            "a waxed sign keeps it"
        );
        assert_eq!(
            game.held(&lp.common).map(|s| s.count),
            Some(2),
            "nothing is used"
        );

        // A `run_command` line runs, and the click ends there.
        let mut command = SignData {
            allow_op_features: true,
            ..SignData::default()
        };
        command.front.click[0] = Some(Tag::compound([
            ("action", Tag::String("run_command".into())),
            (
                "command",
                Tag::String("setblock 5 4 3 minecraft:stone".into()),
            ),
        ]));
        let events = click_sign(
            game,
            lp,
            command,
            held("minecraft:oak_planks", 2, "minecraft:oak_sign"),
        );
        assert_eq!(
            lp.common.lv.world.block(5, 4, 3),
            stone,
            "the click command ran"
        );
        assert_ne!(
            lp.common.lv.world.block(2, 4, 4),
            planks,
            "the command keeps it"
        );
        assert_eq!(
            game.held(&lp.common).map(|s| s.count),
            Some(2),
            "nothing is used"
        );
        assert!(
            !events.iter().any(|e| e.0 == "minecraft:block_place"),
            "{events:?}"
        );
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
