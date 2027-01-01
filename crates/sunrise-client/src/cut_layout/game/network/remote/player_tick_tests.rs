// Test module extracted without changing its logical path.
use mod_api::{Host, HostSide, PlayerRef};
use std::sync::{Arc, Mutex};
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_items::items::ItemStack;
use {
    sunrise_gameplay::game::server_side::native_item_places::tests::open_to_lan,
    sunrise_gameplay_common::game::server_side::native_item_places::tests::guest,
};

#[derive(Debug, PartialEq)]
pub(crate) struct Snapshot {
    pub(in crate::game) phase: &'static str,
    pub(in crate::game) side: &'static str,
    pub(in crate::game) uuid: u128,
    pub(in crate::game) diamonds: u32,
    pub(in crate::game) xp: i32,
    pub(in crate::game) cooldown: Option<i32>,
}

pub(crate) struct Log(pub(crate) Arc<Mutex<Vec<Snapshot>>>);
impl Log {
    pub(crate) fn record(&self, side: HostSide<'_>, player: PlayerRef, phase: &'static str) {
        let (host, side, cooldown): (&dyn Host, _, _) = match side {
            HostSide::Server(host) => {
                assert_eq!(
                    host.players().acting_player().unwrap().uuid(),
                    player.uuid()
                );
                let cooldown = player
                    .item_cooldowns(host)
                    .unwrap()
                    .first()
                    .map(|c| c.ticks_left);
                (host, "server", cooldown)
            }
            HostSide::Client(host) => {
                if host.local_player() != Some(player) {
                    assert_eq!(player.uuid(), 789);
                    assert_eq!(player.body(host).unwrap().id().get(), 66);
                    assert_eq!(player.with_inventory(host, |_| ()), None);
                }
                (host, "client", None)
            }
        };
        self.0.lock().unwrap().push(Snapshot {
            phase,
            side,
            uuid: player.uuid(),
            diamonds: player
                .with_inventory(host, |view| {
                    let diamond = mod_api::__private::item_key("minecraft:diamond");
                    (0..36)
                        .filter_map(|slot| view.get(slot))
                        .filter(|stack| Some(stack.item()) == diamond)
                        .map(|stack| stack.count())
                        .sum::<u32>()
                })
                .unwrap_or_default(),
            xp: player.experience(host).map_or(0, |xp| xp.total),
            cooldown,
        });
    }
}
#[mod_api::__subscriptions]
impl mod_api::Hooks for Log {
    fn player_tick_pre(&self, host: HostSide<'_>, event: &mut mod_api::PlayerTickPreEvent) {
        self.record(host, event.player, "pre");
    }
    fn player_tick_post(&self, host: HostSide<'_>, event: &mut mod_api::PlayerTickPostEvent) {
        self.record(host, event.player, "post");
    }
    fn can_continue_sleeping(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::CanContinueSleepingEvent<'_>,
    ) -> Option<bool> {
        // The sleep rule runs inside the tick, never ahead of Pre.
        let heard = self.0.lock().unwrap();
        assert_eq!(heard.last().unwrap().phase, "pre");
        assert_eq!(heard.last().unwrap().uuid, event.entity);
        Some(false)
    }
}

#[test]
#[ignore = "daily"]
fn guest_ticks_before_player_loaded_and_after_its_timeout() {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![mod_api::ModEntry::new(
        "log",
        Box::new(Log(Arc::clone(&heard))),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                open_to_lan(game, lp);
                let g = guest(1);
                assert!(!g.loaded);
                let mut motion = sunrise_sim::motion::PlayerMotion::new(
                    game.motion,
                    sunrise_core::geometry::Vec3::ZERO,
                );
                motion.health.food.exhaustion = 5.0;
                crate::cut_layout::game::server_side::native_entity_refs::tests::push_guest(
                    game, g,
                );
                let host = game.server.lan.as_ref().unwrap();
                let record = game.server.players.by_conn_mut(host, 1).unwrap();
                let mut body = record.body_parts();
                body.body.install(|_| Box::new(motion));
                body.body.set_food(10, 5.0);
                record
                    .common
                    .cooldowns
                    .add("minecraft:ender_pearl".into(), 3);
                record
                    .common
                    .potion_effects
                    .add(sunrise_level::effects::EffectInstance::new("speed", 10, 0));
                let read = sunrise_sim::lan::GuestRead::of(
                    &game.server.lan.as_ref().unwrap().hub.guests[0],
                    &game.server.players,
                )
                .unwrap();
                assert!(!read.client_loaded());

                // A new join/respawn waits 60 ticks. A dimension change preserves
                // the connection's load timer, including an already elapsed one.
                for (timeout, effect_ticks, cooldown) in [(60, 9, 2), (0, 8, 1)] {
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(0, |g| g.load_timeout = timeout);
                    heard.lock().unwrap().clear();
                    game.tick_guests(lp);
                    let observations = heard.lock().unwrap();
                    assert_eq!(
                        observations
                            .iter()
                            .map(|s| (s.phase, s.uuid))
                            .collect::<Vec<_>>(),
                        [("pre", 123), ("post", 123)]
                    );
                    assert_eq!(observations[0].cooldown, Some(cooldown + 1));
                    assert_eq!(observations[1].cooldown, Some(cooldown));
                    let g = &game.server.lan.as_ref().unwrap().hub.guests[0];
                    let read = sunrise_sim::lan::GuestRead::of(g, &game.server.players).unwrap();
                    assert!(!g.loaded);
                    assert_eq!(g.load_timeout, timeout);
                    assert_eq!(read.client_loaded(), timeout == 0);
                    assert_eq!(read.body.body.position(), [0.0; 3]);
                    assert_eq!(
                        read.progress.effects.get("speed").unwrap().duration,
                        effect_ticks
                    );
                    assert_eq!(
                        (read.body.body.food(), read.body.body.saturation()),
                        (10, 4.0)
                    );
                }
            })
        });
    });
}

#[test]
#[ignore = "daily"]
fn guest_tick_brackets_sleep_cooldowns_pickups_and_death() {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![mod_api::ModEntry::new(
        "log",
        Box::new(Log(Arc::clone(&heard))),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                open_to_lan(game, lp);
                let mut g = guest(1);
                g.loaded = true;
                let mut other = guest(2);
                other.loaded = true;
                crate::cut_layout::game::server_side::native_entity_refs::tests::push_guest(
                    game, g,
                );
                crate::cut_layout::game::server_side::native_entity_refs::tests::push_guest(
                    game, other,
                );
                let host = game.server.lan.as_ref().unwrap();
                game.server
                    .players
                    .by_conn_mut(host, 2)
                    .unwrap()
                    .body_parts()
                    .seed([50.0, 0.0, 50.0]);
                game.server
                    .players
                    .by_conn_mut(host, 1)
                    .unwrap()
                    .common
                    .cooldowns
                    .add("minecraft:ender_pearl".into(), 3);
                let mode = game
                    .server
                    .players
                    .by_conn_mut(host, 1)
                    .unwrap()
                    .mode_parts();
                *mode.sleeping = Some([0, 0, 0]);
                *mode.sleep_timer = 4;
                let diamond = ItemStack::new("minecraft:diamond", 2);
                game.spawn_item(lp, diamond.clone(), [0.0; 3], [0.0; 3], 0);
                let level = game.level(lp, "minecraft:overworld").unwrap();
                assert!(game.level_award_experience(lp, level, 0.0, 0.0, 0.0, 7));
                game.tick_guests(lp);
                let observations = heard.lock().unwrap();
                assert_eq!(
                    observations
                        .iter()
                        .map(|s| (s.phase, s.uuid))
                        .collect::<Vec<_>>(),
                    [("pre", 123), ("post", 123), ("pre", 124), ("post", 124)]
                );
                assert_eq!(
                    observations[0],
                    Snapshot {
                        phase: "pre",
                        side: "server",
                        uuid: 123,
                        diamonds: 0,
                        xp: 0,
                        cooldown: Some(3)
                    }
                );
                assert_eq!(
                    observations[1],
                    Snapshot {
                        phase: "post",
                        side: "server",
                        uuid: 123,
                        diamonds: 2,
                        xp: 7,
                        cooldown: Some(2)
                    }
                );
                assert_eq!(observations[2].diamonds, 0);
                drop(observations);
                // The missing bed is a living-entity continuation failure: immediate wake.
                let host = game.server.lan.as_ref().unwrap();
                let woken = game.server.players.by_conn(host, 1).unwrap().mode_view();
                assert_eq!(woken.sleep_timer, 0);
                assert!(woken.sleeping.is_none());
                assert!(lp.common.pl.inventory.iter().all(Option::is_none));
                heard.lock().unwrap().clear();
                // A real zero-health death-screen tick still gets both endpoints,
                // without use/cooldown/pickup work re-enabled.
                let host = game.server.lan.as_ref().unwrap();
                let mut body = game
                    .server
                    .players
                    .by_conn_mut(host, 1)
                    .unwrap()
                    .body_parts();
                body.death.dead = true;
                body.body.set_health(0.0);
                game.spawn_item(lp, diamond, [0.0; 3], [0.0; 3], 0);
                assert!(game.level_award_experience(lp, level, 0.0, 0.0, 0.0, 7));
                game.tick_guests(lp);
                let observations = heard.lock().unwrap();
                assert_eq!(
                    observations[0],
                    Snapshot {
                        phase: "pre",
                        side: "server",
                        uuid: 123,
                        diamonds: 2,
                        xp: 7,
                        cooldown: Some(2)
                    }
                );
                assert_eq!(
                    observations[1],
                    Snapshot {
                        phase: "post",
                        side: "server",
                        uuid: 123,
                        diamonds: 2,
                        xp: 7,
                        cooldown: Some(2)
                    }
                );
                assert_eq!(observations.len(), 4);
                assert_eq!(lp.common.lv.bodies.items.iter().len(), 1);
            });
        })
    });
}

// `player_name_format` on the name tag over a player (`Player.getDisplayName`).
/// Renames "Steve" and counts how often the hook is asked.
#[cfg(feature = "client")]
pub(crate) struct Captain(pub(crate) std::sync::Arc<std::sync::atomic::AtomicUsize>);

#[cfg(feature = "client")]
#[mod_api::__subscriptions]
impl mod_api::Hooks for Captain {
    fn player_name_format(
        &self,
        _: &dyn mod_api::LoopContext,
        event: &mut mod_api::PlayerNameFormatEvent<'_>,
    ) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if *event.username == mod_api::Text::literal("Steve") {
            *event.displayname = mod_api::Text::literal("Captain Steve");
        }
    }
}

/// A client game with Steve (entity 66) in the level, and the names its tags show.
#[cfg(feature = "client")]
pub(crate) fn tags_over_steve(mods: mod_api::Mods) -> Vec<String> {
    let mut shown = Vec::new();
    mod_platform::testing::with_mods(mods, || {
        crate::entry::install_client_hooks();
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                game.connect_local(lp, client, "name-tag").unwrap();
                let remote = game.client.remote.as_mut().unwrap();
                remote.logged_in = true;
                remote.profile = 456;
                remote.entity_id = 42;
                remote.level_players.insert(66, 789);
                remote.level_player_names.insert(66, "Steve".into());
                let kind = remote.player_type.as_ref().unwrap().clone();
                let at = sunrise_core::geometry::Vec3::new(0.0, 64.0, 2.0);
                let mob = sunrise_sim::mobs::Mob::new(kind.clone(), 0.0);
                let bounds = mob.bounds_at(at);
                let mob_key =
                    game.admit_object_replica(lp, 66, kind.type_key, at, [0.0, 0.0], bounds);
                lp.common.lv.bodies.mobs.insert(mob_key, mob);
                shown = game.shown_name_tags(lp, glam::DVec3::new(0.0, 64.0, 0.0));
            });
        });
    });
    shown
}

#[cfg(feature = "client")]
#[test]
#[ignore = "daily"]
fn the_name_tag_over_a_player_shows_the_name_a_mod_formats() {
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mods = vec![mod_api::ModEntry::new(
        "captain",
        Box::new(Captain(asked.clone())),
    )]
    .into();
    assert_eq!(tags_over_steve(mods), ["Captain Steve"]);
    assert!(asked.load(std::sync::atomic::Ordering::Relaxed) > 0);
}

#[cfg(feature = "client")]
#[test]
#[ignore = "daily"]
fn a_mod_that_does_not_listen_is_never_asked_for_the_name_tag() {
    struct Other;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Other {
        fn register(&self, _: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {}
    }
    let mods = vec![mod_api::ModEntry::new("other", Box::new(Other))].into();
    assert_eq!(tags_over_steve(mods), ["Steve"]);
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
