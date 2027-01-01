//! Campfire food placement's gate and criterion: `CampfireBlock.useItemOn`
//! reached through `ServerPlayerGameMode.useItemOn`, which skips the block
//! while sneaking with something in hand and then triggers
//! ITEM_USED_ON_BLOCK for the use it consumed.
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::game_tests::tests::server_game;
use sunrise_gameplay_common::game::{BlockEntity, Hit, Resources};
use sunrise_items::items::ItemStack;
use sunrise_sim::{
    advancements::{Advancement, Criterion, Rewards, Tree},
    motion::PlayerMotion,
};
use sunrise_world::lazy_json::LazyJson;

/// A server game with a campfire at `pos` (its block entity too) and beef in
/// the main hand, the click forced onto that block.
fn campfire_game<'a>(
    pos: [i32; 3],
    resources: &'a mut Option<Arc<Resources>>,
) -> sunrise_gameplay::game::game_tests::tests::TestServerGame<'a> {
    let mut fixture = server_game(resources);
    let game = fixture.game_mut();
    // A local player, not a dedicated server's silent world: criteria and
    // statistics apply to them.
    game.with_turn(|game, lp| {
        game.options.dedicated = None;
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:campfire")
            .unwrap();
        lp.common
            .lv
            .world
            .set(pos[0], pos[1], pos[2], state)
            .unwrap();
        // A FULL read of this hand-made column (the advancement's block read) finds it ready.
        std::sync::Arc::make_mut(
            lp.common
                .lv
                .world
                .chunks
                .get_mut(&(pos[0] >> 4, pos[2] >> 4))
                .unwrap(),
        )
        .lit = true;
        lp.common.lv.world.block_entities.insert(
            (pos[0], pos[1], pos[2]),
            BlockEntity::Campfire(Box::default()),
        );
        let mut player = PlayerMotion::new(
            game.motion,
            Vec3::new(
                f64::from(pos[0]) + 0.5,
                f64::from(pos[1]),
                f64::from(pos[2]) + 2.5,
            ),
        );
        // `Player.canEat`: hungry, so the beef's own use can start.
        player.health.food.food = 6;
        lp.common.pl.player.set_live(player);
        lp.common.pl.creative = false;
        *game.held_mut(&mut lp.common) = Some(ItemStack::new("minecraft:beef", 4));
        game.server.forced_hit = Some(Hit {
            pos,
            inside: false,
            face: [0, 1, 0],
            point: [
                f64::from(pos[0]) + 0.5,
                f64::from(pos[1]) + 1.0,
                f64::from(pos[2]) + 0.5,
            ],
        });
    });
    fixture
}

/// The campfire's four cooking slots.
fn slots(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    pos: [i32; 3],
) -> usize {
    match lp
        .common
        .lv
        .world
        .block_entities
        .get(&(pos[0], pos[1], pos[2]))
    {
        Some(BlockEntity::Campfire(c)) => c.items.iter().filter(|i| i.is_some()).count(),
        _ => panic!("no campfire block entity at {pos:?}"),
    }
}

/// `ServerPlayerGameMode.useItemOn`: with something in hand, sneaking skips
/// `state.useItemOn` entirely (`suppressUsingBlock`), so the beef is neither
/// placed nor consumed; the item's own use, eating, starts instead. Without
/// the sneak the campfire takes the beef, and the use it consumed triggers
/// ITEM_USED_ON_BLOCK with the stack before the use.
#[test]
#[ignore = "daily"]
fn a_sneak_keeps_the_food_and_placing_it_fires_item_used_on_block() {
    const POS: [i32; 3] = [2, 4, 3];
    let mut resources = None;
    let mut fixture = campfire_game(POS, &mut resources);
    let game = fixture.game_mut();
    // The tree a data pack with one `item_used_on_block` criterion on this
    // campfire would be indexed into.
    let mut tree = Tree::default();
    tree.list.push(Advancement {
        id: "sunrise:test/campfire".into(),
        parent: None,
        display: None,
        criteria: vec![Criterion {
            name: "food".into(),
            trigger: "minecraft:item_used_on_block".into(),
            conditions: LazyJson::from(serde_json::json!({
                "location": {
                    "type": "minecraft:location_check",
                    "predicate": {"block": {"blocks": "minecraft:campfire"}}
                }
            })),
            player: None,
        }],
        requirements: vec![vec!["food".into()]],
        rewards: Rewards::default(),
    });
    tree.by_id.insert("sunrise:test/campfire".into(), 0);
    tree.by_trigger
        .insert("minecraft:item_used_on_block".into(), vec![(0, 0)]);
    game.with_turn(|game, lp| {
        game.adv.tree = Arc::new(tree);
        let hit = game.server.forced_hit.unwrap();
        game.server_set_acting_sneak(lp, true);
        assert!(game.use_hand(lp, Some(&hit)).unwrap());
        assert_eq!(
            slots(&*game, lp, POS),
            0,
            "the sneak put no beef on the fire"
        );
        assert_eq!(
            game.held(&lp.common).unwrap().count,
            4,
            "the beef stayed in hand"
        );
        assert!(lp.common.pl.using.is_some(), "the beef is being eaten");
        assert!(
            !lp.common
                .pl
                .adv_progress
                .has("sunrise:test/campfire", "food"),
            "the skipped block use triggers nothing"
        );
        // Stop eating, let go of the sneak: the same click now feeds the fire.
        lp.common.pl.using = None;
        game.server_set_acting_sneak(lp, false);
        assert!(game.use_hand(lp, Some(&hit)).unwrap());
        assert_eq!(slots(&*game, lp, POS), 1, "the beef went on the fire");
        assert_eq!(game.held(&lp.common).unwrap().count, 3, "one beef was used");
        assert!(lp.common.pl.using.is_none(), "the click was consumed");
        assert!(
            lp.common
                .pl
                .adv_progress
                .has("sunrise:test/campfire", "food"),
            "the placed food fired item_used_on_block"
        );
    });
}
