//! `BucketItem.use` asks `Level.mayInteract` before it touches the world
//! (`BucketItem.java:59`), so on a dedicated server a guest who is not an
//! operator neither empties nor fills a bucket inside the spawn protection
//! radius, while an operator does both, and a non-operator outside it does.
use std::sync::{Arc, atomic::AtomicI32, mpsc};
use sunrise_core::position::ChunkPos;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_protocol::packets::{
    configuration::ClientInformation,
    play::{Serverbound, UseItem},
};
use sunrise_sim::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};

const CONN: u32 = 2;
const GUEST_UUID: u128 = 424;
/// The stone the guest stands on, and the air above it a pour fills.
const FLOOR: [i32; 3] = [8, 199, 8];
const POURED: [i32; 3] = [8, 200, 8];
/// The air above a stone block 17 blocks east of the spawn: past the radius.
const OUTSIDE: [i32; 3] = [25, 200, 8];
/// A water source in the same protected area, and the air its pickup leaves.
const SOURCE: [i32; 3] = [10, 199, 10];

/// `ServerboundUseItemPacket` from a player looking straight down.
fn use_item(sequence: i32) -> Serverbound {
    Serverbound::UseItem(UseItem {
        hand: 0,
        yaw: 0.0,
        pitch: 90.0,
        sequence,
    })
}

#[test]
#[ignore = "daily"]
fn a_guest_without_build_rights_neither_empties_nor_fills_a_bucket_under_spawn_protection() {
    let mut resources = None;
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.options.execution_role =
            sunrise_gameplay_common::game::execution_role::ExecutionRole::DedicatedServer;
        game.build_registries();
        game.set_allow_commands(true);
        lp.common
            .lv
            .block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        // The second chunk holds the floor outside the radius.
        lp.common
            .lv
            .world
            .chunks
            .insert((1, 0), Arc::new(Chunk::empty(1, 0)));
        assert!(game.run_command(lp, "fill 0 199 0 31 199 15 stone"));
        assert!(game.run_command(lp, "setblock 10 199 10 water"));
        // The world spawn sits inside what the guest aims at, and the server
        // protects it (`DedicatedServer.isUnderSpawnProtection`).
        game.level.world_spawn = Some(FLOOR);
        game.lan_host(
            lp,
            sunrise_gameplay::game::lan::LanSettings {
                port: 0,
                guest_commands: true,
                force_game_mode: false,
            },
            NetConfig {
                announce: false,
                ..NetConfig::loopback(0, "bucket-spawn-protection-test".into(), 2)
            },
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
                conn: CONN,
                uuid: GUEST_UUID,
                entity_id: CONN as i32,
                fake: false,
                name: "BucketGuest".into(),
            },
        )
        .unwrap();
        let mut guest = Guest::new(
            guest_key,
            Joined {
                conn: CONN,
                uuid: GUEST_UUID,
                name: "BucketGuest".into(),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            CONN as i32,
            [8.5, 200.0, 8.5],
            2,
        );
        guest.dimension = "minecraft:overworld".into();
        guest.placed = true;
        guest.loaded = true;
        game.server
            .players
            .get_mut(guest_key)
            .unwrap()
            .body_parts()
            .seed([8.5, 200.0, 8.5]);
        let host = game.server.lan.as_mut().unwrap();
        host.hub.guests.push(guest, &mut game.server.players);
        // `spawn-protection` in server.properties, and someone else is an
        // operator: `PlayerList.getOps()` is not empty, so the radius holds.
        host.hub.spawn_protection = 16;
        host.hub.ops.insert(900, 4);

        let registry = game.pack.assets.registry;
        let air = registry.default_state("minecraft:air").unwrap().0;
        let water = registry.default_state("minecraft:water").unwrap().0;
        let state =
            |_game: &sunrise_gameplay::game::ServerGame<'_>,
             lp: &sunrise_gameplay::game::server_side::ServerTurn,
             pos: [i32; 3]| { lp.common.lv.world.block(pos[0], pos[1], pos[2]).0 };
        let held = |game: &sunrise_gameplay::game::ServerGame<'_>| {
            game.server.players.get(guest_key).unwrap().common.inventory[0]
                .as_ref()
                .map(|s| s.item.to_string())
        };
        let give = |game: &mut sunrise_gameplay::game::ServerGame<'_>, item: &str| {
            game.server
                .players
                .get_mut(guest_key)
                .unwrap()
                .common
                .inventory[0] = Some(ItemStack::new(item, 1));
        };
        let move_to = |game: &mut sunrise_gameplay::game::ServerGame<'_>, at: [f64; 3]| {
            game.server
                .players
                .get_mut(guest_key)
                .unwrap()
                .body_parts()
                .seed(at);
        };
        let op = |game: &mut sunrise_gameplay::game::ServerGame<'_>, on: bool| {
            let ops = &mut game.server.lan.as_mut().unwrap().hub.ops;
            if on {
                ops.insert(GUEST_UUID, 4);
            } else {
                ops.remove(&GUEST_UUID);
            }
        };

        // Emptying a water bucket on the floor: the non-operator is refused, and
        // keeps the full bucket.
        give(game, "minecraft:water_bucket");
        game.lan_guest_packet(lp, CONN, use_item(1));
        assert_eq!(
            state(&*game, lp, POURED),
            air,
            "a non-operator's water is refused"
        );
        assert_eq!(
            held(&*game).as_deref(),
            Some("minecraft:water_bucket"),
            "and the refused bucket is not emptied"
        );
        // The same non-operator 17 blocks east of the spawn, past the radius,
        // pours it: `isUnderSpawnProtection` measures the distance to the spawn.
        move_to(game, [25.5, 200.0, 8.5]);
        game.lan_guest_packet(lp, CONN, use_item(2));
        assert_eq!(
            state(&*game, lp, OUTSIDE),
            water,
            "outside the radius a non-operator pours"
        );
        assert_eq!(
            held(&*game).as_deref(),
            Some("minecraft:bucket"),
            "and gets the empty bucket"
        );
        // The same click from an operator pours it inside the radius.
        move_to(game, [8.5, 200.0, 8.5]);
        give(game, "minecraft:water_bucket");
        op(game, true);
        game.lan_guest_packet(lp, CONN, use_item(3));
        assert_eq!(state(&*game, lp, POURED), water, "an operator still pours");
        assert_eq!(
            held(&*game).as_deref(),
            Some("minecraft:bucket"),
            "and gets the empty bucket"
        );
        // Filling from a water source in the protected area, from beside it.
        op(game, false);
        move_to(game, [10.5, 200.0, 10.5]);
        give(game, "minecraft:bucket");
        game.lan_guest_packet(lp, CONN, use_item(4));
        assert_eq!(
            state(&*game, lp, SOURCE),
            water,
            "a non-operator's fill is refused"
        );
        assert_eq!(
            held(&*game).as_deref(),
            Some("minecraft:bucket"),
            "and the refused bucket stays empty"
        );
        // The operator fills it.
        op(game, true);
        game.lan_guest_packet(lp, CONN, use_item(5));
        assert_eq!(state(&*game, lp, SOURCE), air, "an operator still fills");
        assert_eq!(
            held(&*game).as_deref(),
            Some("minecraft:water_bucket"),
            "and gets the full bucket"
        );
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
