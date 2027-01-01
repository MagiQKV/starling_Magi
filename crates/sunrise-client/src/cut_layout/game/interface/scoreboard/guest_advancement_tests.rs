use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::Dim;
use sunrise_gameplay_common::game::commands_common::Target;

#[test]
#[ignore = "daily"]
fn selector_reads_independent_host_and_guest_progress() {
    use std::sync::{Arc, atomic::AtomicI32, mpsc};
    use sunrise_protocol::packets::configuration::ClientInformation;
    use sunrise_sim::{
        lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig},
        motion::PlayerMotion,
    };
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            let scratch = std::env::temp_dir().join(format!(
                "sunrise-guest-selector-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&scratch).unwrap();
            game.server.session.install_fixture_root(scratch.clone());
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, Vec3::new(10.5, 64.0, 0.5)));
            let net = NetConfig {
                announce: false,
                ..NetConfig::lan(0, "selector-test".into(), 2)
            };
            game.lan_host(
                lp,
                sunrise_gameplay::game::server_side::lan::LanSettings {
                    port: 0,
                    guest_commands: true,
                    force_game_mode: false,
                },
                net,
                HubConfig {
                    default_game_mode: 0,
                    guest_commands: true,
                    force_game_mode: false,
                    hardcore: false,
                    view_distance: 2,
                    simulation_distance: 2,
                    allow_flight: false,
                    seed: 0,
                    max_players: 2,
                    integrated: false,
                    levels: Default::default(),
                    level_seeds: Default::default(),
                },
            )
            .unwrap();
            let (tx, _rx) = mpsc::channel();
            let guest_key = sunrise_sim::lan::PlayerSlab::allocate(
                &mut game.server.players,
                sunrise_sim::lan::ActorIdentity {
                    conn: 2,
                    uuid: 2,
                    entity_id: 2,
                    fake: false,
                    name: "SelectorGuest".into(),
                },
            )
            .unwrap();
            let mut guest = Guest::new(
                guest_key,
                Joined {
                    conn: 2,
                    uuid: 2,
                    name: "SelectorGuest".into(),
                    properties: Vec::new(),
                    info: ClientInformation::new(2),
                    brand: "test".into(),
                    sender: PlayerSender::new(tx, Arc::default()),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:25565".parse().unwrap(),
                    expected: false,
                },
                2,
                [20.5, 64.0, 0.5],
                2,
            );
            guest.dimension = Dim::Overworld.id().into();
            guest.placed = true;
            game.server
                .players
                .get_mut(guest_key)
                .unwrap()
                .body_parts()
                .seed([20.5, 64.0, 0.5]);
            guest.loaded = true;
            game.server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .push(guest, &mut game.server.players);

            const ROOT: &str = "minecraft:story/root";
            const CRITERION: &str = "crafting_table";
            game.advancement_tree();
            assert!(game.adv.tree.get(ROOT).is_some());
            assert!(
                game.server
                    .players
                    .get_mut(guest_key)
                    .unwrap()
                    .common
                    .adv_progress
                    .grant(ROOT, CRITERION, "2026-11-05 00:00:00 +0000")
            );
            let select = |g: &mut sunrise_gameplay::game::ServerGame<'_>,
                          lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                          condition: &str| {
                let text = format!("@a[advancements={{{ROOT}={condition}}}]");
                let s = sunrise_command::selector::parse(
                    &mut sunrise_command::Reader::new(&text),
                    &sunrise_command::args::Registries::default(),
                    true,
                )
                .unwrap();
                g.select(lp, &s)
            };
            // The real Game traversal must read the selected guest, not the host.
            assert_eq!(select(game, lp, "true"), vec![Target::Guest(2)]);
            assert_eq!(select(game, lp, "false"), vec![Target::Player]);
            assert_eq!(
                select(game, lp, "{crafting_table=true}"),
                vec![Target::Guest(2)]
            );
            assert_eq!(
                select(game, lp, "{crafting_table=false}"),
                vec![Target::Player]
            );
            assert!(
                lp.common
                    .pl
                    .adv_progress
                    .grant(ROOT, CRITERION, "2026-11-05 00:00:00 +0000")
            );
            assert!(
                game.server
                    .players
                    .get_mut(guest_key)
                    .unwrap()
                    .common
                    .adv_progress
                    .revoke(ROOT, CRITERION)
            );
            assert_eq!(select(game, lp, "true"), vec![Target::Player]);
            assert_eq!(select(game, lp, "false"), vec![Target::Guest(2)]);
            assert_eq!(
                select(game, lp, "{crafting_table=true}"),
                vec![Target::Player]
            );
            assert_eq!(
                select(game, lp, "{crafting_table=false}"),
                vec![Target::Guest(2)]
            );
            std::fs::remove_dir_all(scratch).unwrap();
        });
    });
}
