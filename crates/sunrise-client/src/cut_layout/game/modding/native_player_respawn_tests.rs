//! `PlayerRef::respawn` through the public handle: the Respawn button for a dead player, and
//! each refusal by name.
use mod_api::{Hooks, PlayerRespawnedEvent, RespawnRefusal, ServerHost, prelude::*};
use std::sync::{Arc, Mutex};
use sunrise_gameplay::game::native_guest_turn_tests::with_guests;
use sunrise_gameplay::game::server_side::ServerAt;

fn set_dead(game: &mut sunrise_gameplay::game::ServerGame<'_>, conn: u32, dead: bool) {
    let key = game
        .server
        .lan
        .as_ref()
        .unwrap()
        .hub
        .guest(conn)
        .unwrap()
        .player;
    let mut body = game.server.players.get_mut(key).unwrap().body_parts();
    body.death.dead = dead;
    body.body.set_health(if dead { 0.0 } else { 20.0 });
}

fn is_dead(game: &sunrise_gameplay::game::ServerGame<'_>, conn: u32) -> bool {
    let key = game
        .server
        .lan
        .as_ref()
        .unwrap()
        .hub
        .guest(conn)
        .unwrap()
        .player;
    game.server.players.get(key).unwrap().body_view().death.dead
}

/// Records each `player_respawned`.
struct Heard(Arc<Mutex<Vec<(u128, String, bool)>>>);

#[mod_api::__subscriptions]
impl Hooks for Heard {
    fn player_respawned(&self, _: &mut dyn ServerHost, event: &mut PlayerRespawnedEvent<'_>) {
        self.0
            .lock()
            .unwrap()
            .push((event.player, event.name.to_owned(), event.end_conquered));
    }
}

/// A dead player is respawned as their client's button does, `player_respawned` is heard once,
/// and the same handle is then refused as alive.
#[test]
#[ignore = "daily"]
fn a_dead_player_is_respawned_once() {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![mod_api::ModEntry::new(
        "heard",
        Box::new(Heard(heard.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_guests(|game| {
            game.with_turn(|game, lp| {
                let b = ServerAt { g: game, lp }.players().server_players()[1];
                set_dead(game, 13, true);
                assert_eq!(b.respawn(&mut ServerAt { g: game, lp }), Ok(()));
                assert!(!is_dead(game, 13));
                assert_eq!(b, NativeServerGameExt1::player(game, lp, b.uuid()).unwrap());
                assert_eq!(*heard.lock().unwrap(), [(13, "guest13".to_owned(), false)]);
                assert_eq!(
                    b.respawn(&mut ServerAt { g: game, lp }),
                    Err(RespawnRefusal::Alive)
                );
                assert_eq!(heard.lock().unwrap().len(), 1, "not respawned twice");
            });
        });
    });
}

/// A removed End player can use the same API as the Respawn button.
#[test]
#[ignore = "daily"]
fn a_player_who_won_the_game_is_respawned_alive_as_the_button_does() {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![mod_api::ModEntry::new(
        "heard",
        Box::new(Heard(heard.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_guests(|game| {
            game.with_turn(|game, lp| {
                let b = ServerAt { g: game, lp }.players().server_players()[1];
                let key = game
                    .server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(13, |g| g.player)
                    .unwrap();
                game.server.players.get_mut(key).unwrap().common.spawn =
                    Some(sunrise_core::geometry::Vec3::new(3.5, 64.0, 5.5));
                game.remove_old_player_for_clone(lp, 13, false);
                let key = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(13)
                    .unwrap()
                    .player;
                game.server
                    .players
                    .get_mut(key)
                    .unwrap()
                    .server
                    .data
                    .won_game = true;
                assert!(!is_dead(game, 13));
                assert_eq!(b.respawn(&mut ServerAt { g: game, lp }), Ok(()));
                assert_eq!(*heard.lock().unwrap(), [(13, "guest13".to_owned(), true)]);
                assert_eq!(
                    b.respawn(&mut ServerAt { g: game, lp }),
                    Err(RespawnRefusal::Alive)
                );
            });
        });
    });
}

/// Each refusal has its own name and changes nothing: a living player, a call inside another
/// player's hook, a handle whose player has left, a fake player, the world's own player, and a
/// client.
#[test]
#[ignore = "daily"]
fn each_respawn_refusal_has_its_own_name_and_changes_nothing() {
    use sunrise_core::geometry::Vec3;
    use sunrise_sim::motion::PlayerMotion;
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let b = ServerAt { g: game, lp }.players().server_players()[1];
            // Alive.
            assert_eq!(
                b.respawn(&mut ServerAt { g: game, lp }),
                Err(RespawnRefusal::Alive)
            );
            assert!(!is_dead(game, 13));

            // Inside another player's hook (their state swapped in), though b is dead.
            set_dead(game, 13, true);
            game.as_player(lp, 12, |game, lp| {
                assert_eq!(
                    b.respawn(&mut ServerAt { g: game, lp }),
                    Err(RespawnRefusal::InPlayerHook)
                );
            })
            .unwrap();
            assert!(is_dead(game, 13), "still dead");

            // A fake player has no connection.
            let level =
                NativeEntityRefsCommonGameExt1::level(game, lp, "minecraft:overworld").unwrap();
            let fake = game.fake_player(lp, level, 100, "robot").unwrap();
            assert_eq!(
                fake.respawn(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }),
                Err(RespawnRefusal::NoConnection)
            );

            // The world's own player has none either.
            {
                let _serving =
                    sunrise_gameplay::game::server_side::integrated::tests::install_serving(
                        game, false,
                    );
                game.level.player_uuid = Some([0, 0, 0, 99]);
                let mut body = PlayerMotion::new(game.motion, Vec3::new(0.0, 64.0, 0.0));
                body.entity_id = 99;
                lp.common.pl.player.set_live(body);
                let owner = NativeServerGameExt1::player(game, lp, 99).unwrap();
                assert_eq!(
                    owner.respawn(&mut sunrise_gameplay::game::server_side::ServerAt {
                        g: game,
                        lp
                    }),
                    Err(RespawnRefusal::NoConnection)
                );
                lp.common.pl.player.clear();
                game.level.player_uuid = None;
            }

            // A handle of another world epoch, and one whose player has left.
            let stale = mod_api::__private::game::player_ref(
                mod_api::WorldEpoch::new(b.epoch().get() + 1),
                b.record(),
                b.uuid(),
            );
            assert_eq!(
                stale.respawn(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }),
                Err(RespawnRefusal::Stale)
            );
            let hub = &mut game.server.lan.as_mut().unwrap().hub;
            let index = hub.guests.connection_index(13).unwrap();
            hub.guests.remove(index, &mut game.server.players);
            assert_eq!(
                b.respawn(&mut ServerAt { g: game, lp }),
                Err(RespawnRefusal::Stale)
            );

            // Client refusal is enforced at compile time (`ClientGame` is not a `ServerHost`).
        });
    });
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1;
