//! Exercise both owning player tick routes, not the standalone swim oracle.
#![cfg(feature = "client")]
use mod_api::{CanStartSwimmingEvent, EquipmentSlot, Hooks, Host, LogicalSide, SwimmingCheck};
use std::sync::Arc;
use std::sync::Mutex;
use sunrise_client_gameplay::game::client_side::remote_client::session_state::RemoteDimensionEntry;
use sunrise_gameplay_common::game::native_hooks::can_start_swimming::SprintGameExt;
use sunrise_gameplay_common::game::remote::{Chunk, ItemStack, Keys, PlayerMotion, Vec3, play};
use winit::keyboard::KeyCode;
use {
    crate::game::server_side::native_entity_refs::tests::with_client_game,
    sunrise_gameplay::game::native_entity_refs::tests::with_game,
};

#[derive(Clone, Default)]
struct SwimRules(Arc<Mutex<Vec<(LogicalSide, SwimmingCheck, u32)>>>);

#[mod_api::__subscriptions]
impl Hooks for SwimRules {
    fn can_start_swimming(
        &self,
        host: &dyn Host,
        event: &mut CanStartSwimmingEvent,
    ) -> Option<bool> {
        let body = event.player.body(host).unwrap();
        self.0
            .lock()
            .unwrap()
            .push((event.side, event.check, body.entity().id().get()));
        let feet =
            host.living(body.entity())?
                .with_equipment(host, EquipmentSlot::Feet, |feet| feet.item())?;
        let item = mod_api::__private::item_key_id(feet)?;
        match (event.check, item) {
            (SwimmingCheck::Entry, "minecraft:leather_boots")
            | (SwimmingCheck::ShallowWater, "minecraft:golden_boots") => Some(false),
            (SwimmingCheck::Entry, "minecraft:iron_boots") => Some(true),
            _ => None,
        }
    }
}

struct MutatesQuery;

#[mod_api::__subscriptions]
impl Hooks for MutatesQuery {
    fn can_start_swimming(&self, _: &dyn Host, event: &mut CanStartSwimmingEvent) -> Option<bool> {
        event.check = SwimmingCheck::ShallowWater;
        None
    }
}

fn water_column(
    game: &mut sunrise_gameplay_common::game::CommonGame<'_>,
    lp: &mut sunrise_gameplay_common::game::CommonTurn,
) {
    let water = game
        .pack
        .assets
        .registry
        .default_state("minecraft:water")
        .unwrap();
    for y in 64..=66 {
        lp.lv.world.set(4, y, 4, water).unwrap();
    }
}

#[test]
#[ignore = "daily"]
fn local_swim_eligibility_replaces_entry_and_the_shallow_sprint_query() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::remote::swim_start_tests::local_swim_eligibility_replaces_entry_and_the_shallow_sprint_query",
        || {
            let rules = SwimRules::default();
            let mods = vec![
                mod_api::ModEntry::new("rewrite-query", Box::new(MutatesQuery)),
                mod_api::ModEntry::new("swim", Box::new(rules.clone())),
            ]
            .into();
            mod_platform::testing::with_mods(mods, || {
                with_client_game(|game| {
                    game.with_here(|game, lp| {
                    let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, client, "swim-client").unwrap();
                    let remote = game.client.remote.as_mut().unwrap();
                    remote.entity_id = 42;
                    remote.profile = 42;
                    game.enter_remote_dimension(
                        lp, &play::SpawnInfo {
                            dimension_type: 0,
                            dimension: "minecraft:overworld".into(),
                            seed: 0,
                            game_type: 0,
                            previous_game_type: None,
                            debug: false,
                            flat: true,
                            last_death: None,
                            portal_cooldown: 0,
                            sea_level: 63,
                        },
                        RemoteDimensionEntry::Login,
                        sunrise_client::level_loading::Reason::Other,
                    );
                    let remote = game.client.remote.as_mut().unwrap();
                    remote.logged_in = true;
                    remote.loaded_sent = true;
                    remote.level_load.finish();
                    game.client
                        .streaming
                        .insert_remote(&mut lp.common.lv.world, Chunk::empty(0, 0));
                    water_column(game, &mut lp.common);
                    let mut player = PlayerMotion::new(game.motion, Vec3::new(4.5, 64.5, 4.5));
                    player.entity_id = 42;
                    lp.common.pl.player.set_live(player);
                    let tick = |game: &mut sunrise_client_gameplay::game::ClientGame<'_>, lp: &mut sunrise_client_gameplay::game::ClientTurn| {
                        game.tick_local_player(lp, Vec::new(), 7, None).unwrap();
                    };
                    // Seed the previous eye sample without asking the entry predicate.
                    tick(game, lp);
                    assert!(rules.0.lock().unwrap().is_empty());
                    game.insert_device_key(KeyCode::KeyW);
                    lp.common.pl.armor[3] = Some(ItemStack::new("minecraft:leather_boots", 1));
                    lp.common.pl
                        .player
                        .as_mut()
                        .unwrap()
                        .set_sprinting(true)
                        .unwrap();
                    tick(game, lp);
                    let p = lp.common.pl.player.as_ref().unwrap();
                    assert!(p.is_under_water());
                    assert!(p.sprinting, "forward input keeps the existing sprint");
                    assert!(!p.swimming, "the equipment rule refused swim entry");
                    assert_eq!(
                        std::mem::take(&mut *rules.0.lock().unwrap()),
                        [
                            (LogicalSide::Client, SwimmingCheck::Entry, 42),
                            (LogicalSide::Client, SwimmingCheck::ShallowWater, 42),
                        ]
                    );

                    lp.common.pl.armor[3] = Some(ItemStack::new("minecraft:golden_boots", 1));
                    lp.common.pl
                        .player
                        .as_mut()
                        .unwrap()
                        .set_sprinting(false)
                        .unwrap();
                    game.player_sprint_tick(
                        lp, Keys {
                            forward: true,
                            sprint: true,
                            ..Keys::default()
                        },
                        7,
                        None,
                    )
                    .unwrap();
                    assert!(!lp.common.pl.player.as_ref().unwrap().sprinting);
                    assert_eq!(
                        std::mem::take(&mut *rules.0.lock().unwrap()),
                        [(LogicalSide::Client, SwimmingCheck::ShallowWater, 42),]
                    );

                    lp.common.pl.armor[3] = Some(ItemStack::new("minecraft:iron_boots", 1));
                    let p = lp.common.pl.player.as_mut().unwrap();
                    p.position = Vec3::new(10.5, 64.5, 10.5);
                    p.velocity = Vec3::ZERO;
                    p.set_sprinting(true).unwrap();
                    tick(game, lp);
                    assert!(lp.common.pl.player.as_ref().unwrap().swimming);
                    assert_eq!(
                        std::mem::take(&mut *rules.0.lock().unwrap()),
                        [(LogicalSide::Client, SwimmingCheck::Entry, 42),]
                    );

                    // A newly mounted sprinter is asked before the boat's sprint
                    // decision stops sprinting. An affirmative answer cannot make
                    // a passenger swim, and the next tick doesn't ask again.
                    game.clear_device_keys();
                    let p = lp.common.pl.player.as_mut().unwrap();
                    p.swimming = false;
                    p.set_sprinting(true).unwrap();
                    let at = Vec3::new(10.5, 64.5, 10.5);
                    let boat = sunrise_gameplay_common::game::boats_common::Boat::new(
                        "oak".into(),
                        at,
                        0.0,
                    );
                    let kind = sunrise_gameplay_common::game::boats_common::boat_keys("oak")
                        .unwrap()[0];
                    let key =
                        game.admit_object_replica(lp, 71, kind, at, [0.0, 0.0], boat.bounds_at(at));
                    lp.common.lv.bodies.boats.insert(key, boat);
                    game.seat_local_on(71);
                    tick(game, lp);
                    let p = lp.common.pl.player.as_ref().unwrap();
                    assert!(!p.swimming && !p.sprinting);
                    assert_eq!(
                        std::mem::take(&mut *rules.0.lock().unwrap()),
                        [(LogicalSide::Client, SwimmingCheck::Entry, 42)]
                    );
                    tick(game, lp);
                    assert!(rules.0.lock().unwrap().is_empty());
                });
                });
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn swim_entry_reads_each_authoritative_guests_own_equipment() {
    use {
        sunrise_gameplay::game::server_side::native_item_places::tests::open_to_lan,
        sunrise_gameplay_common::game::server_side::native_item_places::tests::guest,
    };
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::remote::swim_start_tests::swim_entry_reads_each_authoritative_guests_own_equipment",
        || {
            let rules = SwimRules::default();
            let mods = vec![mod_api::ModEntry::new("swim", Box::new(rules.clone()))].into();
            mod_platform::testing::with_mods(mods, || {
                with_game(|game| {
                    game.with_turn(|game, lp| {
                        open_to_lan(game, lp);
                        lp.lv
                            .streaming
                            .insert_remote(&mut lp.common.lv.world, Chunk::empty(0, 0));
                        water_column(game, &mut lp.common);
                        let mut ids = Vec::new();
                        for (conn, position, boots) in [
                            (1, [4.5, 64.5, 4.5], "minecraft:leather_boots"),
                            (2, [10.5, 64.5, 10.5], "minecraft:iron_boots"),
                        ] {
                            let mut body = guest(conn);
                            body.loaded = true;
                            let motion = PlayerMotion::new(
                                game.motion,
                                Vec3::new(position[0], position[1], position[2]),
                            );
                            ids.push(body.entity_id as u32);
                            body.player = sunrise_sim::lan::PlayerSlab::allocate(
                                &mut game.server.players,
                                sunrise_sim::lan::ActorIdentity {
                                    conn: body.conn,
                                    uuid: body.uuid,
                                    entity_id: body.entity_id,
                                    fake: body.is_fake(),
                                    name: body.name.as_str().into(),
                                },
                            )
                            .unwrap();
                            let record = game.server.players.get_mut(body.player).unwrap();
                            let mut parts = record.body_parts();
                            parts.seed(position);
                            parts.body.install(|_| Box::new(motion));
                            record.common.armor[3] = Some(ItemStack::new(boots, 1));
                            let server = &mut game.server;
                            server
                                .lan
                                .as_mut()
                                .unwrap()
                                .hub
                                .guests
                                .push(body, &mut server.players);
                            game.guest_server_tick(lp, conn, true);
                            let host = game.server.lan.as_ref().unwrap();
                            game.server
                                .players
                                .by_conn_mut(host, conn)
                                .unwrap()
                                .body_parts()
                                .body
                                .set_sprinting(true);
                        }
                        for (conn, swims) in [(1, false), (2, true)] {
                            game.guest_server_tick(lp, conn, true);
                            let host = game.server.lan.as_ref().unwrap();
                            let body = game.server.players.by_conn(host, conn).unwrap().body_view();
                            assert_eq!(body.body.motion().unwrap().swimming, swims);
                            assert!(body.body.sprinting());
                        }
                        assert_eq!(
                            std::mem::take(&mut *rules.0.lock().unwrap()),
                            [
                                (LogicalSide::Server, SwimmingCheck::Entry, ids[0]),
                                (LogicalSide::Server, SwimmingCheck::Entry, ids[1]),
                            ]
                        );
                        let key = game
                            .server
                            .lan
                            .as_ref()
                            .unwrap()
                            .hub
                            .guest(1)
                            .unwrap()
                            .player;
                        game.server.players.get_mut(key).unwrap().common.armor[3] = None;
                        game.guest_server_tick(lp, 1, true);
                        let body = game.server.players.get(key).unwrap().body_view();
                        assert!(body.body.motion().unwrap().swimming);
                    });
                });
            });
        },
    );
}
