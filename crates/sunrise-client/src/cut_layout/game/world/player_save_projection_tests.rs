use std::sync::{Arc, atomic::AtomicI32, mpsc};
use sunrise_core::geometry::Vec3;
use sunrise_core::nbt::Tag;
use sunrise_core::position::ChunkPos;
use sunrise_level::chunk::Chunk;
use sunrise_protocol::packets::configuration::ClientInformation;
use sunrise_sim::{
    lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig, playerdata},
    motion::PlayerMotion,
};

fn check(tag: &Tag, grace: i32, particles: bool, phase: &str, failures: &mut Vec<String>) {
    let expected = [
        (
            "Brain",
            Tag::compound([("memories", Tag::Compound(Default::default()))]),
        ),
        ("current_impulse_context_reset_grace_time", Tag::Int(grace)),
        (
            "spawn_extra_particles_on_fall",
            Tag::Byte(i8::from(particles)),
        ),
    ];
    for (key, value) in expected {
        if tag.get(key) != Some(&value) {
            failures.push(format!(
                "{phase}: {key}: {:?}, expected {value:?}",
                tag.get(key)
            ));
        }
    }
}

fn raw(marker: &str, grace: i32, particles: bool) -> Tag {
    Tag::compound([
        ("h157_marker", Tag::String(marker.into())),
        ("current_impulse_context_reset_grace_time", Tag::Int(grace)),
        (
            "spawn_extra_particles_on_fall",
            Tag::Byte(i8::from(particles)),
        ),
    ])
}

#[test]
#[ignore = "daily"]
fn actual_player_save_tracks_mutable_body_and_keeps_guest_context() {
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
        let scratch = tempfile::tempdir().unwrap();
        game.server.session.install_fixture_root(scratch.path().join("h157-owner"));
        std::fs::create_dir_all(game.server.session.fixture_root_path()).unwrap();
        lp.common.lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        lp.common.lv
            .block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        lp.common.pl.player.set_live(PlayerMotion::new(
            game.motion,
            Vec3::new(8.5, 200.0, 8.5),
        ));
        game.build_registries();
        game.set_allow_commands(true);
        game.set_mode_id(lp, 1);
        let owner_uuid = game.level.ensure_player_uuid();
        assert!(game.run_command(lp, "tick freeze"));
        assert!(game.clock.frozen());
        let clock = game.level_data.game_time;
        let tracker = (game.server.sculk.tracker, game.server.sculk.tracker_loaded);
        let mut failures = Vec::new();
        let initial = game.player_nbt(lp).expect("actual owner getter");
        assert_eq!(
            initial.get("UUID"),
            Some(&Tag::IntArray(owner_uuid.to_vec()))
        );
        assert_eq!(initial.get("Health"), Some(&Tag::Float(20.0_f32.to_bits())));
        assert_eq!(initial.get("playerGameType"), Some(&Tag::Int(1)));
        check(&initial, 0, false, "new owner", &mut failures);
        lp.pl.data.persistent = Some(raw("owner", 99, false));
        {
            let body = lp.common.pl.player.as_mut().unwrap();
            body.impulse.apply_grace_time(37);
            body.spawn_extra_particles_on_fall = true;
            assert_eq!(body.impulse.reset_grace_time, 37);
            assert!(body.spawn_extra_particles_on_fall);
        }
        let live = game.player_nbt(lp).unwrap();
        check(&live, 37, true, "live nondefault beats raw", &mut failures);
        check(
            &game.level.player_tag(&Default::default()),
            37,
            true,
            "actual saved writer",
            &mut failures,
        );
        assert_eq!(live.get("h157_marker"), Some(&Tag::String("owner".into())));
        {
            let body = lp.common.pl.player.as_mut().unwrap();
            body.impulse.reset();
            body.spawn_extra_particles_on_fall = false;
            assert_eq!(body.impulse.reset_grace_time, 0);
        }
        check(
            &game.player_nbt(lp).unwrap(),
            0,
            false,
            "live reset",
            &mut failures,
        );
        // Without a body, the old file is retained until a real body supplies a snapshot.
        lp.common.pl.player.clear();
        game.sync_level(lp);
        check(
            &game.level.player_tag(&Default::default()),
            99,
            false,
            "no body raw retention",
            &mut failures,
        );
        lp.common.pl.player.set_live(PlayerMotion::new(
            game.motion,
            Vec3::new(8.5, 200.0, 8.5),
        ));
        assert_eq!(lp.common.pl.player.as_ref().unwrap().impulse.reset_grace_time, 0);
        assert!(
            !lp.common.pl
                .player
                .as_ref()
                .unwrap()
                .spawn_extra_particles_on_fall
        );
        check(
            &game.player_nbt(lp).unwrap(),
            0,
            false,
            "new body replaces snapshot",
            &mut failures,
        );
        lp.common.pl
            .player
            .as_mut()
            .unwrap()
            .impulse
            .apply_grace_time(37);
        lp.common.pl
            .player
            .as_mut()
            .unwrap()
            .spawn_extra_particles_on_fall = true;
        check(
            &game.player_nbt(lp).unwrap(),
            37,
            true,
            "owner before guest",
            &mut failures,
        );
        let net = NetConfig {
            announce: false,
            ..NetConfig::lan(0, "h157-context".into(), 2)
        };
        game.lan_host(
            lp, sunrise_gameplay::game::lan::LanSettings {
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
        let key = sunrise_sim::lan::PlayerSlab::allocate(
            &mut game.server.players,
            sunrise_sim::lan::ActorIdentity {
                conn: 2,
                uuid: 2,
                entity_id: 2,
                fake: false,
                name: "H157Guest".into(),
            },
        )
        .unwrap();
        let mut guest = Guest::new(
            key,
            Joined {
                conn: 2,
                uuid: 2,
                name: "H157Guest".into(),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            2,
            [12.5, 200.0, 8.5],
            2,
        );
        guest.placed = true;
        guest.loaded = true;
        let mut body = PlayerMotion::new(game.motion, Vec3::new(12.5, 200.0, 8.5));
        body.impulse.apply_grace_time(7);
        assert_eq!(body.impulse.reset_grace_time, 7);
        assert!(!body.spawn_extra_particles_on_fall);
        let record = game.server.players.get_mut(key).unwrap();
        record.server.data.persistent = Some(raw("guest", 88, true));
        let mut parts = record.body_parts();
        parts.seed([12.5, 200.0, 8.5]);
        parts.body.install(|_| Box::new(body));
        let server = &mut game.server;
        server.lan.as_mut().unwrap().hub.guests.push(guest, &mut server.players);
        let guest_tag = game
            .for_player(
                lp, sunrise_gameplay_common::game::commands_common::Target::Guest(2),
                |g, lp| {
                    assert_eq!(lp.common.pl.player.as_ref().unwrap().impulse.reset_grace_time, 7);
                    assert!(!lp.common.pl.player.as_ref().unwrap().spawn_extra_particles_on_fall);
                    g.player_nbt(lp).unwrap()
                },
            )
            .expect("actual as_player context");
        assert_eq!(
            guest_tag.get("UUID"),
            Some(&Tag::IntArray(vec![0, 0, 0, 2]))
        );
        assert_eq!(
            guest_tag.get("h157_marker"),
            Some(&Tag::String("guest".into()))
        );
        check(&guest_tag, 7, false, "active guest body", &mut failures);
        assert_eq!(
            lp.common.pl.player.as_ref().unwrap().impulse.reset_grace_time,
            37
        );
        assert!(
            lp.common.pl
                .player
                .as_ref()
                .unwrap()
                .spawn_extra_particles_on_fall
        );
        // The guest's turn leaves the owner's record as it was.
        assert_eq!(
            lp.pl.data.persistent.as_ref().and_then(|t| t.get("h157_marker")),
            Some(&Tag::String("owner".into()))
        );
        let restored = game.player_nbt(lp).unwrap();
        assert_eq!(
            restored.get("h157_marker"),
            Some(&Tag::String("owner".into()))
        );
        check(
            &restored,
            37,
            true,
            "owner snapshot restored",
            &mut failures,
        );
        let mut saved_guest = sunrise_sim::save::Level::default();
        let guest = &game.server.lan.as_ref().unwrap().hub.guests[0];
        let (record, attachments) = game.server.players.record_and_attachments(guest.player).unwrap();
        assert_eq!(
            record.body_view().body.motion().unwrap().impulse.reset_grace_time,
            7
        );
        let (player, body, progress, mode) = record.all_view(attachments);
        playerdata::store(
            guest,
            player,
            body,
            progress,
            mode,
            &mut saved_guest,
            None,
        );
        check(
            &saved_guest.player_tag(&Default::default()),
            7,
            false,
            "guest store reads its live body",
            &mut failures,
        );
        assert_eq!(game.level_data.game_time, clock);
        assert_eq!(
            (game.server.sculk.tracker, game.server.sculk.tracker_loaded),
            tracker,
            "external-owned tracker must stay untouched"
        );
        eprintln!(
            "H157 actual mutable bodies, reset/new-body, owner/guest, writer and frozen-clock admissions complete"
        );
        assert!(
            failures.is_empty(),
            "actual saved-player projection failures: {failures:#?}"
        );
    });
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
