//! `MinecartHopper.tick` pulls one item a tick, ridden or not: `ServerLevel`
//! ticks the vehicle (`tickNonPassenger`) before its passengers, and
//! `tryConsumeItems` has no rider condition. Sunrise ticks a ridden cart in
//! its rider's turn instead (`tick_cart_riding`, from `guest_vehicle_tick`),
//! which used to move the cart without the suck: a player riding a hopper
//! minecart under a chest got nothing.
use super::super::game_tests::tests::server_game;
use mod_api::EntityId;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::minecarts::cart_key;
use sunrise_gameplay_common::game::minecarts::{CartKind, Minecart};
use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;
use sunrise_items::items::ItemStack;
use sunrise_level::containers::BlockEntity;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};

fn chest(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    x: i32,
) {
    let registry = game.pack.assets.registry;
    let rail = registry.default_state("minecraft:rail").unwrap();
    let chest = registry.default_state("minecraft:chest").unwrap();
    // The rail holds the cart still; the chest sits in the block the cart
    // pulls from (`getLevelY` is y + 0.5, so the block above is y + 1.5).
    lp.common.lv.world.set(x, 64, 8, rail).unwrap();
    lp.common.lv.world.set(x, 65, 8, chest).unwrap();
    lp.common.lv.world.block_entities.insert(
        (x, 65, 8),
        BlockEntity::Chest(vec![Some(ItemStack::new("minecraft:stone", 64)); 27]),
    );
}

fn counts(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    x: i32,
    id: u32,
) -> (u32, u32) {
    let in_chest: u32 = match lp.common.lv.world.block_entities.get(&(x, 65, 8)) {
        Some(BlockEntity::Chest(s)) => s.iter().flatten().map(|s| s.count).sum(),
        _ => 0,
    };
    let cart = lp
        .common
        .lv
        .store
        .by_id(EntityId::new(id).unwrap())
        .and_then(|occupant| occupant.entity_key())
        .unwrap();
    let in_cart: u32 = lp
        .common
        .lv
        .bodies
        .carts
        .get(cart)
        .unwrap()
        .items
        .iter()
        .flatten()
        .map(|s| s.count)
        .sum();
    (in_chest, in_cart)
}

/// A player riding a hopper minecart loads exactly like one without a rider,
/// and keeps its rider.
#[test]
#[ignore = "daily"]
fn a_ridden_hopper_cart_takes_one_item_a_tick() {
    let mut resources = None;
    let mut fixture = server_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        chest(game, lp, 8);
        chest(game, lp, 12);
        for (id, x) in [(1, 8.5), (2, 12.5)] {
            let at = Vec3::new(x, 64.0625, 8.5);
            let base = EntityBase::new(
                EntityId::new(id).unwrap(),
                cart_key(CartKind::Hopper),
                [0, 0, 0, id as i32],
                at,
                DEFAULT_MAX_AIR,
            );
            game.admit_new_cart(
                lp,
                base,
                ColdBase::new(),
                Minecart::new(CartKind::Hopper, at),
            );
        }
        lp.common
            .pl
            .player
            .set_live(sunrise_sim::motion::PlayerMotion::new(
                game.motion,
                Vec3::new(8.5, 64.5, 8.5),
            ));
        // A hopper cart's interact opens its menu (`AbstractMinecartContainer.interact`),
        // so a player only gets in with `/ride`, whose `RideCommand.mount` forces
        // `startRiding` past `isRideable`.
        let mount = sunrise_gameplay_common::game::commands_common::Target::Cart(1);
        assert!(
            game.ride_mount(
                lp,
                sunrise_gameplay_common::game::commands_common::Target::Player,
                mount
            )
            .is_ok(),
            "`/ride` mounts a player on a hopper minecart"
        );
        assert_eq!(
            game.side_player_vehicle(lp),
            Some(1),
            "the rider is in the first cart"
        );
        let empty = lp
            .common
            .lv
            .store
            .by_id(EntityId::new(2).unwrap())
            .and_then(|occupant| occupant.entity_key())
            .unwrap();
        for _ in 0..20 {
            assert!(game.tick_cart_riding(lp, sunrise_sim::sprint::Keys::default()));
            game.tick_cart_body(lp, empty).unwrap();
        }
        assert_eq!(
            game.side_player_vehicle(lp),
            Some(1),
            "the rider keeps its cart"
        );
        let (ridden_chest, ridden_cart) = counts(&*game, lp, 8, 1);
        let (empty_chest, empty_cart) = counts(&*game, lp, 12, 2);
        assert_eq!((empty_cart, empty_chest), (20, 27 * 64 - 20));
        assert_eq!(ridden_cart, 20, "one item a tick while ridden");
        assert_eq!(ridden_chest, 27 * 64 - ridden_cart);
    });
}
