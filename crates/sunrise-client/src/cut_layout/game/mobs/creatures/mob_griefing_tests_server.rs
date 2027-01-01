use super::super::native_entity_refs::tests::with_game;
use std::sync::Arc;
use sunrise_gameplay_common::game::creatures::mob_griefing_tests::Deny;
use {
    sunrise_gameplay::game::server_side::native_item_places::tests::open_to_lan,
    sunrise_gameplay_common::game::server_side::native_item_places::tests::guest,
};

fn push_guest(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    mut guest: sunrise_sim::lan::guest::Guest,
) {
    let server = &mut game.server;
    guest.player = sunrise_sim::lan::PlayerSlab::allocate(
        &mut server.players,
        sunrise_sim::lan::ActorIdentity {
            conn: guest.conn,
            uuid: guest.uuid,
            entity_id: guest.entity_id,
            fake: guest.is_fake(),
            name: guest.name.as_str().into(),
        },
    )
    .unwrap();
    server
        .lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .push(guest, &mut server.players);
}

/// `EntityMobGriefingEvent`: the mod's answer for one entity reaches the
/// game's checks and the mob AI's; another entity keeps the rule, and a
/// check with no entity reads the rule without asking.
#[test]
#[ignore = "daily"]
fn a_mod_denies_one_entity_griefing() {
    let heard = Arc::default();
    let (denied, other) = (900, 901);
    // Guest 5's entity id (`guest` gives `conn + 19`): a player the mod denies.
    let denied_player = 24;
    let mods = vec![mod_api::ModEntry::new(
        "deny",
        Box::new(Deny(vec![denied, denied_player], Arc::clone(&heard))),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                open_to_lan(game, lp);
                assert!(
                    game.ui
                        .rules
                        .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING)
                );
                assert!(!game.can_entity_grief(lp, Some(denied)));
                assert!(game.can_entity_grief(lp, Some(other)));
                assert!(game.can_entity_grief(lp, None));
                let at = sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp,
                };
                let world = at.mob_world_base(&[]);
                assert!(!world.can_grief(denied));
                assert!(world.can_grief(other));
                let asked = heard.lock().unwrap().clone();
                assert_eq!(
                    asked,
                    [(denied, true), (other, true), (denied, true), (other, true)]
                );
                // A large fireball asks for its owner: the ghast the mod denies
                // lights no fire and another ghast's does; a fireball sent back
                // by the guest the mod denies lights none and another guest's
                // does. A gone owner, or none, reads the rule without asking.
                use sunrise_sim::mobs::Who;
                push_guest(game, guest(5));
                push_guest(game, guest(6));
                heard.lock().unwrap().clear();
                assert!(!game.large_fireball_fire(lp, Some(Who::Mob(denied)), None));
                assert!(game.large_fireball_fire(lp, Some(Who::Mob(other)), None));
                assert!(!game.large_fireball_fire(lp, Some(Who::Player), Some(5)));
                assert!(game.large_fireball_fire(lp, Some(Who::Player), Some(6)));
                assert!(game.large_fireball_fire(lp, Some(Who::Player), Some(7)));
                assert!(game.large_fireball_fire(lp, None, None));
                assert_eq!(
                    *heard.lock().unwrap(),
                    [
                        (denied, true),
                        (other, true),
                        (denied_player, true),
                        (25, true)
                    ]
                );
                // `shouldAffectBlocklikeEntities` asks for the exploding entity: a
                // blast that keeps blocks spares decorations when the mod denies
                // it, and reaches them for another exploding entity.
                use {
                    sunrise_gameplay::game::server_side::explosion::BlockInteraction::Destroy,
                    sunrise_gameplay::game::server_side::explosion::BlockInteraction::Keep,
                };
                lp.pl.combat.0.explosion_source = Some(denied);
                assert!(game.blast_spares_decorations(lp, Keep));
                assert!(!game.blast_spares_decorations(lp, Destroy));
                lp.pl.combat.0.explosion_source = Some(other);
                assert!(!game.blast_spares_decorations(lp, Keep));
                lp.pl.combat.0.explosion_source = None;
            });
        });
    });
}
