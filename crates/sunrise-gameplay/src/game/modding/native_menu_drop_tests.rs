use crate::game::native_entity_refs::tests::with_game;
use sunrise_gameplay_common::game::GameGameExt1 as _;
use sunrise_items::items::ItemStack;

fn item_entity_key(
    lp: &crate::game::server_side::ServerTurn,
    id: u32,
) -> sunrise_sim::store::key::EntityKey {
    let id = mod_api::EntityId::new(id).unwrap();
    lp.common.lv.store.by_id(id).unwrap().entity_key().unwrap()
}

#[test]
#[ignore = "daily"]
fn a_stack_is_thrown_from_the_eyes_as_player_drop_does() {
    use sunrise_core::geometry::Vec3;
    use sunrise_sim::motion::PlayerMotion;

    with_game(|game| {
        game.with_turn(|game, lp| {
            // A body to throw from: `with_game` makes none.
            let console_body = Box::new(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)));
            game.with_console_body(lp, console_body, |game, lp| {
                let stone = ItemStack::new("minecraft:stone", 3);
                let before = lp.common.lv.bodies.items.iter().len();
                let id = game.drop_stack_from_eyes(lp, stone.clone(), true).unwrap();
                assert_eq!(lp.common.lv.bodies.items.iter().len(), before + 1);
                let key = item_entity_key(lp, id);
                let thrown = lp.common.lv.bodies.items.get(key).unwrap();
                assert_eq!(&thrown.stack, &stone);
                assert!(thrown.thrower.is_some(), "the drop key names the thrower");
                let id = game.drop_stack_from_eyes(lp, stone.clone(), false).unwrap();
                let key = item_entity_key(lp, id);
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .items
                        .get(key)
                        .unwrap()
                        .thrower
                        .is_none()
                );
                assert_eq!(
                    game.drop_stack_from_eyes(lp, ItemStack::new("minecraft:stone", 0), true),
                    None,
                    "an empty stack is no drop"
                );
            })
        })
    });
}
