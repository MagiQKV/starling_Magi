//! `ItemStack.useOn`'s adventure-mode gate: every item's own `useOn` runs
//! only where `Player.mayBuild` holds or the stack's `can_place_on` matches
//! the clicked block. Tools (an axe), honeycomb, bone meal, shears, a water
//! bottle and a spawn egg used on a block pass in adventure mode otherwise.
use sunrise_command::args::GameMode;
use sunrise_core::nbt::Tag;
use sunrise_gameplay::game::game_tests::tests::server_game;
use sunrise_items::items::ItemStack;
#[cfg(feature = "client")]
use sunrise_protocol::packets::configuration::{RegistryData, RegistryEntry};
use sunrise_sim::first_person_sim::Hand;
use sunrise_world::registry::BlockStateId;
use {sunrise_gameplay_common::game::GuestUse, sunrise_gameplay_common::game::Hit};

/// A server's game with the prepared resources, or `None` where CI has none.
fn game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> Option<sunrise_gameplay::game::game_tests::tests::TestServerGame<'a>> {
    std::env::var_os("SUNRISE_TEST_RESOURCES")?;
    let mut fixture = server_game(resources);
    let game = fixture.game_mut();
    game.build_registries();
    Some(fixture)
}

/// `stack` with a `can_place_on` component naming `block`.
fn placeable(name: &str, count: u32, block: &str) -> ItemStack {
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

/// Puts `name` at `pos` with `properties` overridden, returning its state.
fn place<'g, G: sunrise_gameplay_common::game::SideGame<'g>>(
    game: &mut G,
    lp: &mut sunrise_gameplay_common::game::CommonTurn,
    pos: [i32; 3],
    name: &str,
    properties: &[(&str, &str)],
) -> BlockStateId {
    let registry = &game.pack.assets.registry;
    let mut state = registry
        .state(registry.default_state(name).unwrap())
        .unwrap()
        .clone();
    for (key, value) in properties {
        state.properties.insert((*key).into(), (*value).into());
    }
    let id = registry.id(&state).unwrap();
    lp.lv.world.set(pos[0], pos[1], pos[2], id).unwrap();
    id
}

/// The top face of `pos`, as `Minecraft.hitResult` names it.
fn hit(pos: [i32; 3]) -> Hit {
    Hit {
        pos,
        face: [0, 1, 0],
        point: [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + 1.0,
            f64::from(pos[2]) + 0.5,
        ],
        inside: false,
    }
}

/// Clicks the top of `pos` with `stack`, as `Minecraft.startUseItem` does.
fn click(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    pos: [i32; 3],
    stack: ItemStack,
) {
    lp.common.pl.using = None;
    lp.common.pl.cooldowns = Default::default();
    *game.held_mut(&mut lp.common) = Some(stack);
    let hit = hit(pos);
    game.server.forced_hit = Some(hit);
    game.with_player_actor(lp, |g, lp| g.use_hand(lp, Some(&hit)))
        .unwrap();
}

/// The same click as a LAN guest's `UseItemOn` packet: the server acts for one
/// hand on the block the guest's client named, and stops at `ItemStack.useOn`.
fn click_as_guest(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    pos: [i32; 3],
    stack: ItemStack,
) {
    lp.common.pl.using = None;
    lp.common.pl.cooldowns = Default::default();
    *game.held_mut(&mut lp.common) = Some(stack);
    let hit = hit(pos);
    game.server.forced_hit = Some(hit);
    game.server.guest_use = Some(GuestUse::on_block(Hand::Main));
    game.with_player_actor(lp, |g, lp| g.use_hand(lp, Some(&hit)))
        .unwrap();
    game.server.guest_use = None;
}

fn state(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    pos: [i32; 3],
) -> BlockStateId {
    lp.common.lv.world.block(pos[0], pos[1], pos[2])
}

fn held(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> Option<(String, u32)> {
    game.held(&lp.common).map(|s| (s.item.to_string(), s.count))
}

/// In adventure mode a click without a matching `can_place_on` leaves the
/// block unchanged; one with it acts, as `ItemStack.useOn` does.
#[test]
fn an_adventure_use_on_needs_may_build_or_a_matching_can_place_on() {
    let mut resources = None;
    let Some(mut fixture) = game(&mut resources) else {
        return;
    };
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.set_mode(lp, GameMode::Adventure);

        // AxeItem.useOn: strip an oak log.
        let log = [2, 4, 3];
        let oak_log = place(game, &mut lp.common, log, "minecraft:oak_log", &[]);
        click(game, lp, log, ItemStack::new("minecraft:iron_axe", 1));
        assert_eq!(state(&*game, lp, log), oak_log, "the axe stripped nothing");
        assert_eq!(
            held(&*game, lp),
            Some(("minecraft:iron_axe".into(), 1)),
            "the axe was not used"
        );
        let stripped = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stripped_oak_log")
            .unwrap();
        click(
            game,
            lp,
            log,
            placeable("minecraft:iron_axe", 1, "minecraft:oak_log"),
        );
        assert_eq!(state(&*game, lp, log), stripped, "a matching axe strips");

        // The same click through a guest's `UseItemOn`, as single player runs.
        let guest_log = [3, 4, 3];
        let guest_oak = place(game, &mut lp.common, guest_log, "minecraft:oak_log", &[]);
        click_as_guest(game, lp, guest_log, ItemStack::new("minecraft:iron_axe", 1));
        assert_eq!(
            state(&*game, lp, guest_log),
            guest_oak,
            "the guest's axe stripped nothing"
        );

        // HoneycombItem.useOn: wax a copper block.
        let copper = [4, 4, 3];
        let copper_block = place(game, &mut lp.common, copper, "minecraft:copper_block", &[]);
        click(game, lp, copper, ItemStack::new("minecraft:honeycomb", 2));
        assert_eq!(
            state(&*game, lp, copper),
            copper_block,
            "the honeycomb waxed"
        );
        assert_eq!(
            held(&*game, lp),
            Some(("minecraft:honeycomb".into(), 2)),
            "the honeycomb was not used"
        );
        let waxed = game
            .pack
            .assets
            .registry
            .default_state("minecraft:waxed_copper_block")
            .unwrap();
        click(
            game,
            lp,
            copper,
            placeable("minecraft:honeycomb", 2, "minecraft:copper_block"),
        );
        assert_eq!(
            state(&*game, lp, copper),
            waxed,
            "a matching honeycomb waxes"
        );

        // BoneMealItem.useOn: grow a wheat crop, which is always used up.
        let wheat = [6, 4, 3];
        place(game, &mut lp.common, wheat, "minecraft:wheat", &[]);
        click(game, lp, wheat, ItemStack::new("minecraft:bone_meal", 3));
        assert_eq!(
            held(&*game, lp),
            Some(("minecraft:bone_meal".into(), 3)),
            "the bone meal was not used"
        );
        click(
            game,
            lp,
            wheat,
            placeable("minecraft:bone_meal", 3, "minecraft:wheat"),
        );
        assert_eq!(
            held(&*game, lp),
            Some(("minecraft:bone_meal".into(), 2)),
            "a matching bone meal is used"
        );

        // ShearsItem.useOn: crop a growing plant's head to its top age.
        let vines = [8, 4, 3];
        let young = place(
            game,
            &mut lp.common,
            vines,
            "minecraft:weeping_vines",
            &[("age", "0")],
        );
        click(game, lp, vines, ItemStack::new("minecraft:shears", 1));
        assert_eq!(state(&*game, lp, vines), young, "the shears cropped");
        let grown = {
            let registry = &game.pack.assets.registry;
            let mut state = registry.state(young).unwrap().clone();
            state.properties.insert("age".into(), "25".into());
            registry.id(&state).unwrap()
        };
        click(
            game,
            lp,
            vines,
            placeable("minecraft:shears", 1, "minecraft:weeping_vines"),
        );
        assert_eq!(state(&*game, lp, vines), grown, "matching shears crop");

        // PotionItem.useOn: a water bottle turns dirt to mud.
        let dirt = [10, 4, 3];
        let dirt_state = place(game, &mut lp.common, dirt, "minecraft:dirt", &[]);
        click(
            game,
            lp,
            dirt,
            ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water"),
        );
        assert_eq!(
            state(&*game, lp, dirt),
            dirt_state,
            "the water bottle poured"
        );
        let mud = game
            .pack
            .assets
            .registry
            .default_state("minecraft:mud")
            .unwrap();
        click(
            game,
            lp,
            dirt,
            placeable("minecraft:potion", 1, "minecraft:dirt").with_potion("minecraft:water"),
        );
        assert_eq!(
            state(&*game, lp, dirt),
            mud,
            "a matching water bottle pours"
        );

        // SpawnEggItem.useOn: a pig egg spawns a pig on the clicked face.
        let stone = [12, 4, 3];
        place(game, &mut lp.common, stone, "minecraft:stone", &[]);
        let mobs = lp.common.lv.bodies.mobs.iter().len();
        click(
            game,
            lp,
            stone,
            ItemStack::new("minecraft:pig_spawn_egg", 1),
        );
        assert_eq!(
            lp.common.lv.bodies.mobs.iter().len(),
            mobs,
            "the egg spawned a mob"
        );
        assert_eq!(
            held(&*game, lp),
            Some(("minecraft:pig_spawn_egg".into(), 1)),
            "the egg was not used"
        );
        click(
            game,
            lp,
            stone,
            placeable("minecraft:pig_spawn_egg", 1, "minecraft:stone"),
        );
        assert_eq!(
            lp.common.lv.bodies.mobs.iter().len(),
            mobs + 1,
            "a matching egg spawns"
        );
        assert_eq!(held(&*game, lp), None, "a matching egg is used up");
    });
}

/// A player who may build keeps every one of those uses.
#[test]
fn a_builder_use_on_is_unaffected() {
    let mut resources = None;
    let Some(mut fixture) = game(&mut resources) else {
        return;
    };
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.set_mode(lp, GameMode::Survival);

        let log = [2, 4, 3];
        place(game, &mut lp.common, log, "minecraft:oak_log", &[]);
        click(game, lp, log, ItemStack::new("minecraft:iron_axe", 1));
        let stripped = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stripped_oak_log")
            .unwrap();
        assert_eq!(state(&*game, lp, log), stripped, "the axe strips");

        let copper = [4, 4, 3];
        place(game, &mut lp.common, copper, "minecraft:copper_block", &[]);
        click(game, lp, copper, ItemStack::new("minecraft:honeycomb", 2));
        let waxed = game
            .pack
            .assets
            .registry
            .default_state("minecraft:waxed_copper_block")
            .unwrap();
        assert_eq!(state(&*game, lp, copper), waxed, "the honeycomb waxes");

        let wheat = [6, 4, 3];
        place(game, &mut lp.common, wheat, "minecraft:wheat", &[]);
        click(game, lp, wheat, ItemStack::new("minecraft:bone_meal", 3));
        assert_eq!(
            held(&*game, lp),
            Some(("minecraft:bone_meal".into(), 2)),
            "the bone meal is used"
        );

        let vines = [8, 4, 3];
        let young = place(
            game,
            &mut lp.common,
            vines,
            "minecraft:weeping_vines",
            &[("age", "0")],
        );
        click(game, lp, vines, ItemStack::new("minecraft:shears", 1));
        assert_ne!(state(&*game, lp, vines), young, "the shears crop");

        let dirt = [10, 4, 3];
        place(game, &mut lp.common, dirt, "minecraft:dirt", &[]);
        click(
            game,
            lp,
            dirt,
            ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water"),
        );
        let mud = game
            .pack
            .assets
            .registry
            .default_state("minecraft:mud")
            .unwrap();
        assert_eq!(state(&*game, lp, dirt), mud, "the water bottle pours");

        let stone = [12, 4, 3];
        place(game, &mut lp.common, stone, "minecraft:stone", &[]);
        let mobs = lp.common.lv.bodies.mobs.iter().len();
        click(
            game,
            lp,
            stone,
            ItemStack::new("minecraft:pig_spawn_egg", 1),
        );
        assert_eq!(
            lp.common.lv.bodies.mobs.iter().len(),
            mobs + 1,
            "the egg spawns"
        );
        assert_eq!(held(&*game, lp), None, "the egg is used up");
    });
}

#[cfg(feature = "client")]
#[test]
#[ignore = "daily"]
fn an_adventure_use_on_is_not_predicted_on_the_client() {
    if std::env::var_os("SUNRISE_TEST_RESOURCES").is_none() {
        return;
    }
    sunrise_client_gameplay::game::native_entity_refs::tests::with_client_game(|game| {
        game.with_here(|game, lp| {
            let _pipe =
            sunrise_client_gameplay::game::client_side::native_client_session::tests::logged_client(
                game, lp,
            );
            let remote = game.client.remote.as_mut().unwrap();
            std::sync::Arc::make_mut(&mut remote.registries).add(RegistryData {
                registry: "minecraft:block_transformer".into(),
                entries: vec![RegistryEntry {
                    id: "minecraft:axe".into(),
                    data: None,
                }],
            });
            game.install_server_items();

            lp.common
                .pl
                .player
                .set_live(sunrise_sim::motion::PlayerMotion::new(
                    game.motion,
                    sunrise_core::geometry::Vec3::new(0.5, 4.0, 0.5),
                ));
            lp.common.lv.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
            );
            game.set_local_mode(lp, GameMode::Adventure);
            let log = [2, 4, 3];
            place(game, &mut lp.common, log, "minecraft:oak_log", &[]);
            let axe = ItemStack::new("minecraft:iron_axe", 1);
            *game.held_mut(&mut lp.common) = Some(axe.clone());
            assert!(
                !game.remote_use_block(
                    lp,
                    Hand::Main,
                    mod_api::InteractionAttempt::Press,
                    Some(hit(log))
                ),
                "the axe's strip was predicted"
            );
            *game.held_mut(&mut lp.common) =
                Some(placeable("minecraft:iron_axe", 1, "minecraft:oak_log"));
            assert!(
                game.remote_use_block(
                    lp,
                    Hand::Main,
                    mod_api::InteractionAttempt::Press,
                    Some(hit(log))
                ),
                "a matching can_place_on still predicts the strip"
            );
            game.set_local_mode(lp, GameMode::Survival);
            *game.held_mut(&mut lp.common) = Some(axe);
            assert!(
                game.remote_use_block(
                    lp,
                    Hand::Main,
                    mod_api::InteractionAttempt::Press,
                    Some(hit(log))
                ),
                "a builder's axe still predicts the strip"
            );
        });
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
