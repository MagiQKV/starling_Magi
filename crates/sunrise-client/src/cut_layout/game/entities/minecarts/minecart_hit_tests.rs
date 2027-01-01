//! `VehicleEntity.hurtServer` on a minecart: the `ENTITY_DAMAGE` game event it
//! posts, the `CustomName` `destroy` puts on the drop, and
//! `chestVehicleDestroyed`'s angry piglins. Prepared resources only.
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::ServerGame;
use sunrise_gameplay::game::game_tests::tests::server_game;
use sunrise_gameplay::game::server_side::ServerTurn;
use sunrise_gameplay::game::server_side::minecarts_server::CartHit;
use sunrise_sim::mobs::{Species, Who};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};
use {
    sunrise_gameplay_common::game::minecarts::CartKind,
    sunrise_gameplay_common::game::minecarts::Minecart,
};

/// A server game with a player at `(8.5, 64, 8.5)`, as a window's player is
/// there for the piglins that look at it.
fn game_with_player(
    resources: &mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> sunrise_gameplay::game::game_tests::tests::TestServerGame<'_> {
    let mut fixture = server_game(resources);
    {
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            game.build_registries();
            game.set_allow_commands(true);
            game.hold_console_body(
                lp,
                Box::new(sunrise_sim::motion::PlayerMotion::new(
                    game.motion,
                    Vec3::new(8.5, 64.0, 8.5),
                )),
            );
        });
    }
    fixture
}

fn entity_key(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

fn first_cart_key(lp: &ServerTurn) -> EntityKey {
    lp.common.lv.bodies.carts.iter().next().unwrap().0
}

fn admit_cart(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    id: u32,
    cart: Minecart,
) -> EntityKey {
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        sunrise_gameplay_common::game::minecarts::cart_key(cart.kind),
        [0, 0, 0, id as i32],
        cart.previous,
        DEFAULT_MAX_AIR,
    );
    game.admit_new_cart(lp, base, ColdBase::new(), cart)
}

fn start_events() {
    sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
        .with(|e| *e.borrow_mut() = Some(Vec::new()));
}

fn take_events() -> Vec<(&'static str, [f64; 3], Option<Who>)> {
    sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
        .with(|e| std::mem::take(e.borrow_mut().as_mut().unwrap()))
}

fn stop_events() {
    sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
        .with(|e| *e.borrow_mut() = None);
}

/// `VehicleEntity.hurtServer`: the hit shakes the cart, adds `damage * 10`,
/// and posts one `ENTITY_DAMAGE` at the cart, attributed to
/// `source.getEntity()`; a creative hit posts it too, and discards the cart.
#[test]
#[ignore = "daily"]
fn a_hit_posts_one_entity_damage_from_its_causing_entity() {
    let mut resources = None;
    let mut fixture = game_with_player(&mut resources);
    let game = fixture.game_mut();
    let at = Vec3::new(8.5, 64.0, 8.5);
    game.with_turn(|game, lp| {
        admit_cart(game, lp, 1, Minecart::new(CartKind::Rideable, at));
        let first = entity_key(lp, 1).unwrap();
        start_events();
        assert!(game.hurt_cart_result(lp, first, 1.0, false, false, CartHit::player()));
        assert_eq!(
            take_events(),
            vec![(
                "minecraft:entity_damage",
                [8.5, 64.0, 8.5],
                Some(Who::Player)
            )],
            "one event, at the cart, from the player whose hit it was"
        );
        let hit = lp.common.lv.bodies.carts.get(first).unwrap();
        assert_eq!((hit.hurt_time, hit.damage), (10, 10.0));
        // An arrow's hit is the shooter's (`AbstractArrow.getOwner`), here a mob.
        admit_cart(game, lp, 2, Minecart::new(CartKind::Rideable, at));
        let second = entity_key(lp, 2).unwrap();
        assert!(game.hurt_cart_result(
            lp,
            second,
            1.0,
            false,
            false,
            CartHit::projectile(Some(Who::Mob(7)), None)
        ));
        assert_eq!(
            take_events(),
            vec![(
                "minecraft:entity_damage",
                [8.5, 64.0, 8.5],
                Some(Who::Mob(7))
            )],
            "an arrow attributes the hit to its owner"
        );
        // A creative hit breaks the cart at once, and is heard the same way.
        assert!(game.hurt_cart_result(lp, first, 0.0, true, false, CartHit::player()));
        assert!(entity_key(lp, 1).is_none());
        assert_eq!(take_events().len(), 1, "a creative hit posts it too");
        stop_events();
    });
}

/// `VehicleEntity.destroy`: the drop is the cart's item, carrying the
/// vehicle's `CustomName` (`DataComponents.CUSTOM_NAME`).
#[test]
#[ignore = "daily"]
fn a_broken_cart_drops_its_item_under_its_name() {
    let mut resources = None;
    let mut fixture = game_with_player(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        assert!(game.run_command(lp, r#"summon minecart 8.5 64 8.5 {CustomName:"Boat"}"#));
        assert_eq!(lp.common.lv.bodies.carts.iter().len(), 1);
        let cart = first_cart_key(lp);
        assert_eq!(
            lp.common.lv.bodies.carts.get(cart).unwrap().kind,
            CartKind::Rideable
        );
        assert!(game.hurt_cart_result(lp, cart, 100.0, false, false, CartHit::default()));
        assert_eq!(
            lp.common.lv.bodies.carts.iter().len(),
            0,
            "the cart is broken"
        );
        assert_eq!(lp.common.lv.bodies.items.len(), 1, "the cart item alone");
        let stack = &lp.common.lv.bodies.items.iter().next().unwrap().1.stack;
        assert_eq!(&*stack.item, "minecraft:minecart");
        assert_eq!(
            stack.custom_name().as_deref(),
            Some("Boat"),
            "the drop is named as the cart was"
        );
    });
}

/// The piglin calm again, before the next case.
fn calm(_game: &mut ServerGame<'_>, lp: &mut ServerTurn, piglin: EntityKey) {
    let m = lp.common.lv.bodies.mobs.get_mut(piglin).unwrap();
    m.extra.anger = 0;
    m.ai.target = None;
    m.extra.piglin.guarded_angry_at = None;
}

/// `chestVehicleDestroyed`: a player's own hit that breaks a chest cart, with
/// `entity_drops` on, angers the piglins that see the player; a creative hit
/// only discards the cart, so they stay calm.
#[test]
#[ignore = "daily"]
fn a_chest_cart_broken_by_a_player_angers_the_piglins_that_see_them() {
    let mut resources = None;
    let mut fixture = game_with_player(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.server.next_entity = game.server.next_entity.max(74);
        assert!(game.run_command(
            lp,
            "summon piglin 8.5 64 12.5 {NoAI:1b,PersistenceRequired:1b}"
        ));
        let piglin = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .find(|(_, m)| m.species() == Species::Piglin)
            .map(|(key, _)| key)
            .expect("the summoned piglin");
        assert!(
            game.ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::ENTITY_DROPS)
        );
        let at = Vec3::new(8.5, 64.0, 8.5);
        admit_cart(game, lp, 71, Minecart::new(CartKind::Chest, at));
        admit_cart(game, lp, 72, Minecart::new(CartKind::Chest, at));
        // A creative hit discards the cart: nothing drops, no one is angered.
        let first = entity_key(lp, 71).unwrap();
        assert!(game.hurt_cart_result(lp, first, 0.0, true, false, CartHit::player()));
        assert!(lp.common.lv.bodies.items.is_empty());
        assert!(
            lp.common
                .lv
                .bodies
                .mobs
                .get(piglin)
                .unwrap()
                .extra
                .piglin
                .guarded_angry_at
                .is_none(),
            "a creative hit angers no piglin"
        );
        // `/damage ... by @p`: the player is the hit's direct entity, too.
        assert!(game.run_command(
            lp,
            "damage @e[type=chest_minecart,limit=1] 100 minecraft:player_attack by @p"
        ));
        assert_eq!(
            lp.common.lv.bodies.carts.iter().len(),
            0,
            "the damage command broke the cart"
        );
        assert!(
            lp.common
                .lv
                .bodies
                .mobs
                .get(piglin)
                .unwrap()
                .extra
                .piglin
                .guarded_angry_at
                .is_some(),
            "by @p angers the piglins that see the player"
        );
        calm(game, lp, piglin);
        // A player's own hit that breaks it does.
        admit_cart(game, lp, 73, Minecart::new(CartKind::Chest, at));
        let third = first_cart_key(lp);
        assert!(game.hurt_cart_result(lp, third, 100.0, false, false, CartHit::player()));
        assert_eq!(lp.common.lv.bodies.carts.iter().len(), 0);
        let m = lp.common.lv.bodies.mobs.get(piglin).unwrap();
        assert!(
            m.extra.piglin.guarded_angry_at.is_some(),
            "the piglin saw it"
        );
        assert_eq!(
            sunrise_sim::mobs::piglin::angry_at(m),
            Some(600),
            "PiglinAi.setAngerTarget's 600 ticks"
        );
        assert_eq!(m.ai.target, Some(Who::Player));
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
