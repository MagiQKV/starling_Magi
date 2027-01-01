//! Cancelled guest bodies survive turn reconstruction without repeating die.
use mod_api::{Flow, Hooks, HostSide, LivingDeathEvent, ModEntry, PlayerTickPreEvent, ServerHost};
use std::sync::{Arc, Mutex};
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;

#[derive(Default)]
struct Seen {
    pub deaths: u32,
    ticks: u32,
}
struct Probe {
    pub seen: Arc<Mutex<Seen>>,
    heal: bool,
}
#[mod_api::__subscriptions]
impl Hooks for Probe {
    fn living_death(&self, host: &mut dyn ServerHost, event: &mut LivingDeathEvent<'_>) -> Flow {
        self.seen.lock().unwrap().deaths += 1;
        if self.heal {
            let entity = host.entity(event.entity).unwrap();
            let living = host.living(entity).unwrap();
            assert!(living.set_health(host, 5.0));
        }
        Flow::Cancel
    }
    fn player_tick_pre(&self, host: HostSide<'_>, event: &mut PlayerTickPreEvent) {
        let HostSide::Server(host) = host else {
            return;
        };
        let tick = {
            let mut seen = self.seen.lock().unwrap();
            seen.ticks += 1;
            seen.ticks
        };
        if tick == 8 {
            let body = event.player.body(host).unwrap().entity();
            assert!(body.teleport_to(host, [8.5, 80.0, 8.5], None));
        }
    }
}

fn lifecycle(heal: bool) {
    crate::entry::install_client_hooks();
    let seen = Arc::new(Mutex::new(Seen::default()));
    mod_platform::testing::with_mods(
        vec![ModEntry::new(
            "guest-death-lifecycle",
            Box::new(Probe {
                seen: seen.clone(),
                heal,
            }),
        )]
        .into(),
        || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    game.build_registries();
                    game.load_server_loot();
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                    sunrise_gameplay::game::native_player_death::tests::add_guest(game, lp);
                    let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
                    let record = game.server.players.get_mut(key).unwrap();
                    record.common.inventory[0] = Some(ItemStack::new("minecraft:diamond", 3));
                    record.common.carried = Some(ItemStack::new("minecraft:diamond", 2));
                    {
                        let mut body = record.body_parts();
                        body.body.set_health(0.0);
                        body.body.set_position([4.5, 80.0, 4.5]);
                    }
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(0, |guest| {
                            guest.loaded = true;
                            guest.load_timeout = 0;
                        });
                    game.guest_die(lp, 0, 1);
                    for tick in 1..=20 {
                        if tick == 8 {
                            // A same-entity level restore has replaced the motion before
                            // the hook borrows it; entering the turn resets CombatTracker.
                            let _ = game
                                .server
                                .players
                                .get_mut(key)
                                .unwrap()
                                .body_parts()
                                .take_body(true);
                        }
                        game.tick_guests(lp);
                        let host = game.server.lan.as_ref().unwrap();
                        let guest = host
                            .hub
                            .guest_read(host.hub.guests[0].conn, &game.server.players)
                            .unwrap();
                        assert_eq!(guest.body.death.death_time, if heal { 0 } else { tick });
                        assert_eq!(guest.body_present(), heal || tick < 20);
                        assert_eq!(seen.lock().unwrap().deaths, 1);
                        let record = game.server.players.get(key).unwrap();
                        assert_eq!(
                            record.common.inventory[0],
                            Some(ItemStack::new("minecraft:diamond", 3))
                        );
                        assert_eq!(
                            record.common.carried,
                            Some(ItemStack::new("minecraft:diamond", 2))
                        );
                        assert_eq!(lp.common.lv.bodies.items.iter().len(), 0);
                    }
                    assert_eq!(seen.lock().unwrap().ticks, 20);
                    let record = game.server.players.get_mut(key).unwrap();
                    assert_eq!(record.body_view().body.position(), [8.5, 80.0, 8.5]);
                    let mut body = record.body_parts();
                    let _ = body.take_body(false);
                    assert!(!body.death.death_canceled);
                    assert_eq!(body.death.death_time, 0);
                    // Clearing lifecycle is required even when no old motion remains.
                    body.death.death_canceled = true;
                    body.death.death_time = 19;
                    assert!(body.take_body(false).is_none());
                    assert!(!body.death.death_canceled);
                    assert_eq!(body.death.death_time, 0);
                });
            })
        },
    );
}

#[test]
#[ignore = "daily"]
fn cancelled_corpse_teleported_in_player_tick_keeps_original_removal_deadline() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::guest_death_lifecycle_tests::cancelled_corpse_teleported_in_player_tick_keeps_original_removal_deadline",
        || lifecycle(false),
    );
}

#[test]
#[ignore = "daily"]
fn listener_healed_guest_stays_visible_through_player_tick_teleport() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::guest_death_lifecycle_tests::listener_healed_guest_stays_visible_through_player_tick_teleport",
        || lifecycle(true),
    );
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
