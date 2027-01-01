use crate::game::creatures::loaded_arrow_shot_tests::start_events;
use crate::game::creatures::loaded_arrow_shot_tests::stop_events;
use crate::game::creatures::loaded_arrow_shot_tests::take_shots;
use crate::game::creatures::loaded_arrow_shot_tests::with_game;
use std::sync::Arc;
use sunrise_sim::mobs::Who;

#[test]
#[ignore = "daily"]
fn finish_hit_uses_registered_guest_context_and_restores_the_host() {
    use std::sync::{atomic::AtomicI32, mpsc};
    use sunrise_protocol::packets::configuration::ClientInformation;
    use sunrise_sim::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
    with_game(|game| {
        game.with_turn(|game, lp| {
        game.lan_host(
            lp, sunrise_gameplay::game::lan::LanSettings {
                port: 0,
                guest_commands: true,
                force_game_mode: false,
            },
            NetConfig {
                announce: false,
                ..NetConfig::loopback(0, "arrow-test".into(), 2)
            },
            HubConfig {
                default_game_mode: 1,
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
        let key = sunrise_sim::lan::PlayerSlab::allocate(
            &mut game.server.players,
            sunrise_sim::lan::ActorIdentity {
                conn: 2,
                uuid: 114,
                entity_id: 2,
                fake: false,
                name: "ArrowGuest".into(),
            },
        ).unwrap();
        let mut guest = Guest::new(
            key,
            Joined {
                conn: 2,
                uuid: 114,
                name: "ArrowGuest".into(),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            2,
            [6.5, 200.0, 6.5],
            2,
        );
        guest.dimension = "minecraft:overworld".into();
        guest.placed = true;
        guest.loaded = true;
        let server = &mut game.server;
        server.players.get_mut(key).unwrap().server.permission = 4;
        server.players.get_mut(key).unwrap().body_parts().seed([6.5, 200.0, 6.5]);
        server.lan.as_mut().unwrap().hub.guests.push(guest, &mut server.players);
        let host_uuid = game.acting_player_uuid(lp);
        game.as_player(lp, 2,|g, lp| {
            assert_eq!(g.server.players.actor_conn(), Some(2));
            assert_eq!(g.acting_player_uuid(lp),[0,0,0,114]);
            assert!(g.run_command(lp, "item replace entity @s weapon.mainhand with crossbow[charged_projectiles=[{id:\"minecraft:arrow\",count:1}]]"));
            let bow=g.held(&lp.common).unwrap().clone();assert!(g.use_crossbow(lp, &bow));
        }).unwrap();
        assert_eq!(game.acting_player_uuid(lp), host_uuid);
        assert_eq!(game.server.players.actor_conn(), None);
        let key = lp.common.lv.bodies.projectiles.iter().last().map(|(key, _)| key).unwrap();
        let arrow = lp.common.lv.bodies.projectiles.remove(key).unwrap();
        assert_eq!(arrow.guest, Some(2));
        assert_eq!(arrow.owner, Some(Who::Player));
        assert_eq!(arrow.owner_ref.as_ref().map(|o| sunrise_sim::store::base::u128_to_uuid(o.uuid())), Some([0, 0, 0, 114]));
        assert!(!arrow.arrow.as_ref().unwrap().has_been_shot);
        let at = lp.common.lv.store.base(key).unwrap().position().components();
        start_events();
        game.finish_arrow_hit(lp, key, arrow, sunrise_sim::entities::arrows::EntityHit::Deflected);
        let first = take_shots();
        assert_eq!(game.acting_player_uuid(lp), host_uuid);
        assert_eq!(game.server.players.actor_conn(), None);
        assert_eq!(game.server.lan.as_ref().unwrap().hub.guests[0].uuid, 114);
        assert!(
            lp.common.lv
                .bodies
                .projectiles
                .get(key)
                .unwrap()
                .arrow
                .as_ref()
                .unwrap()
                .has_been_shot
        );
        game.tick_projectiles(lp).unwrap();
        assert!(take_shots().is_empty());
        stop_events();
        assert_eq!(
            first,
            vec![("minecraft:projectile_shoot", at, Some(Who::Player))]
        );
    });
    });
}
