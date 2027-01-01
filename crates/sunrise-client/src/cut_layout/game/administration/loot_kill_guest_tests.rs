//! `LootCommand.dropKillLoot` under `execute as <guest>`: the source's
//! entity is the killer, so a connected player is `LAST_DAMAGE_PLAYER`
//! (`killed_by_player` holds) and its own weapon counts for looting, while
//! the message goes to the issuer (tools/test_loot_kill_guest_parity.py
//! measures the same on vanilla 26.3).
use crate::game::load_resources;
use crate::settings::Settings;
use std::sync::{Arc, atomic::AtomicI32, mpsc};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::Dim;
use sunrise_gameplay_common::game::Options;
use sunrise_gameplay_common::game::Resources;
use sunrise_gameplay_common::game::execution_role;
use sunrise_gameplay_common::game::resource_load::Progress;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_protocol::packets::configuration::ClientInformation;
use sunrise_sim::{
    lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig},
    motion::PlayerMotion,
};

const GUEST: &str = "H038Guest";
const ELDER: &str = "00000038-0000-0000-0000-000000000001";
const PIG: &str = "00000038-0000-0000-0000-000000000002";

/// A host on a stone floor, holding a plain sword, with one connected,
/// placed guest (conn 2), an elder guardian, a pig and a chest.
fn game(
    resources: &mut Option<std::sync::Arc<Resources>>,
) -> sunrise_gameplay::game::ServerGame<'_> {
    let root = std::path::PathBuf::from(
        std::env::var_os("SUNRISE_TEST_RESOURCES")
            .expect("set SUNRISE_TEST_RESOURCES to prepared resources"),
    );
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let res = resources.insert(loaded.resources);
    let mut game = sunrise_gameplay::game::ServerGame::new(
        res,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    game.with_turn(|game, lp| {
        game.build_registries();
        game.set_allow_commands(true);
        for x in 0..2 {
            lp.common
                .lv
                .world
                .chunks
                .insert((x, 0), Arc::new(Chunk::empty(x, 0)));
            lp.common
                .lv
                .block_ticks
                .add_empty_chunk(sunrise_core::position::ChunkPos::new(x, 0))
                .unwrap();
        }
        assert!(game.run_command(lp, "fill 0 99 0 31 99 15 stone"));
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(4.5, 100.0, 6.5)));
        let net = NetConfig {
            announce: false,
            ..NetConfig::lan(0, "h038-test".into(), 2)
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
        // Reserve the manually installed guest in the shared runtime ID allocator.
        game.server.next_entity = game.server.next_entity.max(2);
        let (tx, _rx) = mpsc::channel();
        let guest_key = sunrise_sim::lan::PlayerSlab::allocate(
            &mut game.server.players,
            sunrise_sim::lan::ActorIdentity {
                conn: 2,
                uuid: 2,
                entity_id: 2,
                fake: false,
                name: GUEST.into(),
            },
        )
        .unwrap();
        let mut guest = Guest::new(
            guest_key,
            Joined {
                conn: 2,
                uuid: 2,
                name: GUEST.into(),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            2,
            [22.5, 101.0, 9.5],
            1,
        );
        guest.placed = true;
        guest.loaded = true;
        game.server
            .players
            .get_mut(guest_key)
            .unwrap()
            .body_parts()
            .seed([22.5, 101.0, 9.5]);
        // Its own weapon: a diamond sword with Looting III.
        let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
        sword.data_mut().enchantments = vec![("minecraft:looting".into(), 3)];
        game.server
            .players
            .get_mut(guest_key)
            .unwrap()
            .common
            .inventory[0] = Some(sword);
        game.server
            .lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .push(guest, &mut game.server.players);
        lp.common.pl.player.as_mut().unwrap().position = Vec3::new(4.5, 100.0, 4.5);
        lp.common.pl.inventory[lp.common.pl.selected] =
            Some(ItemStack::new("minecraft:diamond_sword", 1));
        assert!(game.run_command(lp, "setblock 8 100 8 chest"));
        assert!(game.run_command(lp, "difficulty normal"));
        let still = "NoAI:1b,NoGravity:1b,PersistenceRequired:1b,Silent:1b";
        let mut setup = |command: String| {
            game.server.chat_capture = Some(Vec::new());
            let ok = game.run_command(lp, &command);
            let said = game.server.chat_capture.take().unwrap_or_default();
            let said: Vec<_> = said
                .iter()
                .map(sunrise_game_data::text::Text::plain)
                .collect();
            assert!(ok, "{command}: {said:?}");
        };
        setup(format!(
            "summon elder_guardian 12.5 100 12.5 {{{still},UUID:[I;56,0,0,1]}}"
        ));
        setup(format!(
            "summon pig 12.5 100 4.5 {{{still},UUID:[I;56,0,0,2]}}"
        ));
    });
    game
}

/// Runs `command`: whether it succeeded and what the issuer was told.
fn run(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    command: &str,
) -> (bool, Vec<String>) {
    game.server.chat_capture = Some(Vec::new());
    let ok = game.run_command(lp, command);
    let said = game.server.chat_capture.take().unwrap_or_default();
    (
        ok,
        said.iter()
            .map(sunrise_game_data::text::Text::plain)
            .collect(),
    )
}

/// The chest's items after `command` puts the guardian's kill loot in it,
/// and what the issuer was told.
fn loot(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    command: &str,
) -> (Vec<String>, Vec<String>) {
    // An empty chest answers "Nothing changed" here; that is fine.
    let _ = game.run_command(lp, "data merge block 8 100 8 {Items:[]}");
    let (_, said) = run(game, lp, command);
    let items = (0..27)
        .filter_map(|i| {
            game.slot_get(
                lp,
                &sunrise_gameplay::game::commands::items::Slot::Block([8, 100, 8], i),
            )
        })
        .map(|s| s.item.to_string())
        .collect();
    (items, said)
}

#[test]
#[ignore = "daily"]
fn loot_kill_as_a_guest_is_killed_by_that_player() {
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    let insert = format!("loot insert 8 100 8 kill {ELDER}");
    let sponge = |items: &[String]| items.iter().any(|i| i == "minecraft:wet_sponge");
    // The host: a player kill.
    game.with_turn(|game, lp| {
        let (host, _) = loot(game, lp, &insert);
        assert!(sponge(&host), "{host:?}");
        // A pig: no player kill.
        let (pig, _) = loot(game, lp, &format!("execute as {PIG} run {insert}"));
        assert!(!sponge(&pig), "{pig:?}");
        // As the guest: the guest is the killer, and the issuer is told.
        let (guest, said) = loot(game, lp, &format!("execute as {GUEST} run {insert}"));
        assert!(sponge(&guest), "killed by the guest: {guest:?}");
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].starts_with("Dropped "), "{said:?}");
        // The host's own place and stack are its own again.
        let p = lp.common.pl.player.as_ref().unwrap().position;
        assert_eq!([p.x, p.y, p.z], [4.5, 100.0, 4.5]);
        let held = lp.common.pl.inventory[lp.common.pl.selected]
            .as_ref()
            .unwrap();
        assert_eq!(
            (&*held.item, held.data().is_some()),
            ("minecraft:diamond_sword", false)
        );
    });
}

/// The full stacks (item, count, components) after `command`.
fn loot_stacks(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    command: &str,
) -> Vec<(String, u32, bool)> {
    let _ = game.run_command(lp, "data merge block 8 100 8 {Items:[]}");
    assert!(game.run_command(lp, command));
    (0..27)
        .filter_map(|i| {
            game.slot_get(
                lp,
                &sunrise_gameplay::game::commands::items::Slot::Block([8, 100, 8], i),
            )
        })
        .map(|s| (s.item.to_string(), s.count, s.data().is_some()))
        .collect()
}

/// Added controls (after the baseline): an empty-handed guest is still the
/// killer, with its empty hand and not the host's sword, and reading its
/// stack draws nothing from the loot's random sequence; a guest that is not
/// there keeps the old rule; every player's state is back afterwards.
#[test]
#[ignore = "daily"]
fn an_empty_handed_guest_is_the_killer_and_a_missing_one_is_not() {
    let insert = format!("loot insert 8 100 8 kill {ELDER}");
    let mut looting = ItemStack::new("minecraft:diamond_sword", 1);
    looting.data_mut().enchantments = vec![("minecraft:looting".into(), 3)];
    // As the empty-handed guest, while the host holds a Looting III sword.
    let mut first_resources = None;
    let mut first = game(&mut first_resources);
    first.with_turn(|first, lp| {
        let guest_key = first
            .server
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guest(2)
            .unwrap()
            .player;
        first
            .server
            .players
            .get_mut(guest_key)
            .unwrap()
            .common
            .inventory[0] = None;
        lp.common.pl.inventory[lp.common.pl.selected] = Some(looting.clone());
        let as_guest = loot_stacks(first, lp, &format!("execute as {GUEST} run {insert}"));
        assert!(
            as_guest.iter().any(|s| s.0 == "minecraft:wet_sponge"),
            "{as_guest:?}"
        );
        // The host's own kill with an empty hand, from the same sequence state.
        let mut other_resources = None;
        let mut other = game(&mut other_resources);
        let as_host = other.with_turn(|other, lp| {
            lp.common.pl.inventory[lp.common.pl.selected] = None;
            loot_stacks(other, lp, &insert)
        });
        assert_eq!(
            as_guest, as_host,
            "the guest's empty hand, and no extra draw"
        );
        // Everyone is as before.
        let held = lp.common.pl.inventory[lp.common.pl.selected]
            .as_ref()
            .unwrap();
        assert_eq!(
            (&*held.item, held.count, held.data().is_some()),
            ("minecraft:diamond_sword", 1, true)
        );
        let p = lp.common.pl.player.as_ref().unwrap().position;
        assert_eq!(
            ([p.x, p.y, p.z], lp.common.lv.dim()),
            ([4.5, 100.0, 4.5], Dim::Overworld)
        );
        let record = first.server.players.get(guest_key).unwrap();
        assert_eq!(
            (
                record.body_view().body.position(),
                record.common.selected,
                record.common.inventory[0].is_none()
            ),
            ([22.5, 101.0, 9.5], 0, true)
        );
        // A connected player that is not there: the old rule (no player kill).
        let mut missing = first.player_source(lp);
        missing.entity = Some(sunrise_gameplay::game::commands::Target::Guest(99));
        let _ = first.run_command(lp, "data merge block 8 100 8 {Items:[]}");
        assert!(first.execute_line(lp, &insert, missing).is_ok());
        let items: Vec<String> = (0..27)
            .filter_map(|i| {
                first.slot_get(
                    lp,
                    &sunrise_gameplay::game::commands::items::Slot::Block([8, 100, 8], i),
                )
            })
            .map(|s| s.item.to_string())
            .collect();
        assert!(
            !items.iter().any(|i| i == "minecraft:wet_sponge"),
            "{items:?}"
        );
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
