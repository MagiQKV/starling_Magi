//! After `armor_stand_manipulate` returns without cancelling, the game finds the stand again by its
//! id and checks what the click was decided on; a change spends the click and nothing moves.
use crate::game::server_side::hook_meddler_tests::with_meddler;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::InteractTarget;
use sunrise_items::items::ItemStack;
use sunrise_sim::entities::ArmorStand;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};

const STAND: i32 = 21;

/// A stand with arms at the origin and a guest acting on it, holding an iron helmet.
fn set_up(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    let at = Vec3::new(0.5, 64.0, 0.5);
    let kind = mod_api::__private::resolved_entity_type_key("minecraft:armor_stand").unwrap();
    let base = EntityBase::new(
        mod_api::EntityId::new(STAND as u32).unwrap(),
        kind,
        [0, 0, 0, STAND],
        at,
        DEFAULT_MAX_AIR,
    );
    let mut stand = ArmorStand::new(at, 0.0);
    stand.show_arms = true;
    game.admit_new_armor_stand(lp, base, ColdBase::new(), stand);
    game.server.players.forged_actor().uuid = Some(7);
    game.server.players.forged_actor().name = Some("Alex".into());
    let selected = lp.common.pl.selected;
    lp.common.pl.inventory[selected] = Some(ItemStack::new("minecraft:iron_helmet", 1));
}

fn click() -> Option<InteractTarget> {
    Some(InteractTarget {
        id: STAND,
        location: [0.0, 1.7, 0.0],
    })
}

#[test]
#[ignore = "daily"]
fn a_stand_the_listener_removed_spends_the_click() {
    with_meddler(
        |host| {
            assert!(
                host.commands()
                    .run_command("kill @e[type=minecraft:armor_stand]")
            );
        },
        |game, gate| {
            game.with_turn(|game, lp| {
                set_up(game, lp);
                gate.arm();
                assert!(game.interact_armor_stand(lp, click()));
                assert!(gate.fired());
                assert!(lp.common.lv.bodies.armor_stands.iter().next().is_none());
                assert_eq!(
                    game.held(&lp.common).map(|h| &*h.item),
                    Some("minecraft:iron_helmet"),
                    "the helmet stays in the hand"
                );
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_slot_the_listener_filled_spends_the_click() {
    with_meddler(
        |host| {
            assert!(host.commands().run_command(
                "item replace entity @e[type=minecraft:armor_stand,limit=1] armor.head with minecraft:diamond_helmet"
            ));
        },
        |game, gate| {
            game.with_turn(|game, lp| {
                set_up(game, lp);
                gate.arm();
                assert!(game.interact_armor_stand(lp, click()));
                assert!(gate.fired());
                let stand = lp
                    .common
                    .lv
                    .bodies
                    .armor_stands
                    .iter()
                    .next()
                    .map(|(_, s)| s);
                let worn = stand.expect("the stand stays").equipment[5].as_ref();
                assert_eq!(worn.map(|w| &*w.item), Some("minecraft:diamond_helmet"));
                assert_eq!(
                    game.held(&lp.common).map(|h| &*h.item),
                    Some("minecraft:iron_helmet"),
                    "the click moved nothing"
                );
            });
        },
    );
}
