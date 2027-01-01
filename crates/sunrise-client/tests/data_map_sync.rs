//! Configuration negotiation and play-phase synchronization of synced data maps over a real
//! loopback connection (`Lan` + `Hub` + `net::Session`), matching NeoForge's
//! `RegistryDataMapNegotiation`, `ClientRegistryManager`, and `RegistryDataMapSyncPayload`.
extern crate sunrise_client_lib as sunrise_client;
#[path = "support/loopback.rs"]
mod loopback;

use loopback::{Host, Resources, connect_vanilla_to_config};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
    time::{Duration, Instant},
};
use sunrise_client::{
    data_map_net::{self, KnownEntry, LocalDataMaps, SyncedDataMapsSnapshot},
    lan::{Lan, NetConfig, data::SyncData},
    net::{Event, LocalInventory, Session},
};
use sunrise_core::nbt::Tag;
use sunrise_protocol::packets::{Empty, configuration as cfg, play};
use sunrise_world::item_defaults::ItemData;

fn connect(port: u16, name: &str, data: &Arc<ItemData>, local_data_maps: LocalDataMaps) -> Session {
    loopback::connect(
        port,
        name,
        data,
        LocalInventory {
            data_maps: local_data_maps,
            ..Default::default()
        },
    )
}

fn drive_join(host: &mut Host, session: &Session) -> Result<Vec<play::Clientbound>, String> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut pending = Vec::new();
    loop {
        host.tick();
        let mut joined = false;
        for receipt in session.poll() {
            let (event, _credit) = receipt.into_parts();
            let event = match event {
                Event::Configuration(task) => {
                    let Some(effect) = task.handle() else {
                        continue;
                    };
                    effect
                }
                Event::Cookie(task) => {
                    task.handle();
                    continue;
                }
                Event::FinishConfiguration(change) => {
                    change.acknowledge();
                    continue;
                }
                event => event,
            };
            match event {
                Event::Joined { .. } => joined = true,
                Event::Disconnected { reason, .. } => return Err(reason),
                Event::Packet(packet) => pending.push(*packet),
                _ => {}
            }
        }
        if joined {
            return Ok(pending);
        }
        assert!(Instant::now() < deadline, "timed out waiting for join");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn take_data_map_sync(
    pending: &mut Vec<play::Clientbound>,
    expected_registry: &str,
) -> Option<HashMap<String, Vec<(String, Tag)>>> {
    let found = pending.iter().enumerate().find_map(|(i, packet)| {
        let play::Clientbound::CustomPayload(p) = packet else {
            return None;
        };
        if p.channel != data_map_net::SYNC_CHANNEL {
            return None;
        }
        let (registry, maps) = data_map_net::decode_sync_payload(&p.data).unwrap();
        (registry == expected_registry).then_some((i, maps))
    });
    let (i, maps) = found?;
    pending.remove(i);
    Some(maps)
}

fn wait_data_map_sync(
    host: &mut Host,
    session: &Session,
    pending: &mut Vec<play::Clientbound>,
    expected_registry: &str,
) -> HashMap<String, Vec<(String, Tag)>> {
    if let Some(maps) = take_data_map_sync(pending, expected_registry) {
        return maps;
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        host.tick();
        for receipt in session.poll() {
            let (event, _credit) = receipt.into_parts();
            match event {
                Event::Disconnected { reason, .. } => {
                    panic!(
                        "disconnected while waiting for sunrise:data_map_sync for {expected_registry}: {reason}"
                    );
                }
                Event::Packet(packet) => pending.push(*packet),
                _ => {}
            }
        }
        if let Some(maps) = take_data_map_sync(pending, expected_registry) {
            return maps;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for sunrise:data_map_sync for {expected_registry}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn known(registry: &str, map_id: &str, mandatory: bool) -> KnownEntry {
    KnownEntry {
        registry: registry.to_owned(),
        map_id: map_id.to_owned(),
        mandatory,
    }
}

/// Optional and Required maps sync on join and update on reload (removing dropped entries).
#[test]
#[ignore = "daily"]
fn optional_and_required_maps_sync_on_join_and_update_on_reload() {
    let _publication = data_map_net::isolate_server_publication();
    let entries = LocalDataMaps::from_entries(vec![
        known("minecraft:item", "chemlib:fuel", true),
        known("minecraft:item", "chemlib:hint", false),
    ]);

    let mut initial = BTreeMap::new();
    initial.insert(
        "minecraft:item".to_owned(),
        vec![
            (
                "chemlib:fuel".to_owned(),
                vec![
                    ("minecraft:coal".to_owned(), Tag::Int(1600)),
                    ("minecraft:stick".to_owned(), Tag::Int(100)),
                ],
            ),
            (
                "chemlib:hint".to_owned(),
                vec![("minecraft:coal".to_owned(), Tag::Int(1))],
            ),
        ],
    );
    data_map_net::serve(Some(Arc::new(SyncedDataMapsSnapshot {
        registries: initial,
    })));

    let (_resources, data) = Resources::new("data-map-sync", "join-and-reload");
    let mut host = Host::start(SyncData::empty(), "Data map sync", entries.clone());
    let session = connect(host.port(), "SyncClient", &data, entries);
    let mut pending = drive_join(&mut host, &session).expect("matching Sunrise client must join");

    // Wait for initial play-phase sync payload.
    let synced = wait_data_map_sync(&mut host, &session, &mut pending, "minecraft:item");
    assert_eq!(
        synced["chemlib:fuel"],
        vec![
            ("minecraft:coal".to_owned(), Tag::Int(1600)),
            ("minecraft:stick".to_owned(), Tag::Int(100)),
        ]
    );
    assert_eq!(
        synced["chemlib:hint"],
        vec![("minecraft:coal".to_owned(), Tag::Int(1))]
    );

    // Simulate /reload: update coal and remove stick completely.
    let mut reloaded = BTreeMap::new();
    reloaded.insert(
        "minecraft:item".to_owned(),
        vec![
            (
                "chemlib:fuel".to_owned(),
                vec![("minecraft:coal".to_owned(), Tag::Int(2400))],
            ),
            ("chemlib:hint".to_owned(), vec![]),
        ],
    );
    data_map_net::serve(Some(Arc::new(SyncedDataMapsSnapshot {
        registries: reloaded,
    })));
    for guest in host.hub.online_players() {
        data_map_net::sync_connection(&guest.sender);
    }

    let updated = wait_data_map_sync(&mut host, &session, &mut pending, "minecraft:item");
    assert_eq!(
        updated["chemlib:fuel"],
        vec![("minecraft:coal".to_owned(), Tag::Int(2400))]
    );
    assert!(updated["chemlib:hint"].is_empty());
}

/// A join whose configuration completed before `/reload` receives the reloaded generation's
/// `UpdateTags` before its `sunrise:data_map_sync` payload on the game thread.
#[test]
#[ignore = "daily"]
fn join_spanning_reload_resends_current_tags_before_data_maps() {
    use sunrise_protocol::packets::configuration::{RegistryTags, TagEntry};

    let _publication = data_map_net::isolate_server_publication();
    let entries = LocalDataMaps::from_entries(vec![known("minecraft:item", "chemlib:fuel", false)]);

    let mut initial_sync = SyncData::empty();
    initial_sync.tags.registries.push(RegistryTags {
        registry: "minecraft:item".into(),
        tags: vec![TagEntry {
            name: "test:fuels".into(),
            ids: vec![1],
        }],
    });
    let mut initial_maps = BTreeMap::new();
    initial_maps.insert(
        "minecraft:item".to_owned(),
        vec![(
            "chemlib:fuel".to_owned(),
            vec![("minecraft:coal".to_owned(), Tag::Int(100))],
        )],
    );
    data_map_net::serve(Some(Arc::new(SyncedDataMapsSnapshot {
        registries: initial_maps,
    })));

    let (_resources, data) = Resources::new("data-map-sync", "interleaved-join");
    let mut host = Host::start(initial_sync, "Data map sync", entries.clone());
    let session = connect(host.port(), "InterleavedJoin", &data, entries);

    // Finish configuration under generation 1 before Hub::tick runs begin_player_join.
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut joined = false;
    while !joined {
        for receipt in session.poll() {
            let (event, _credit) = receipt.into_parts();
            let event = match event {
                Event::Configuration(task) => {
                    let Some(effect) = task.handle() else {
                        continue;
                    };
                    effect
                }
                Event::Cookie(task) => {
                    task.handle();
                    continue;
                }
                Event::FinishConfiguration(change) => {
                    change.acknowledge();
                    continue;
                }
                event => event,
            };
            match event {
                Event::Joined { .. } => joined = true,
                Event::Disconnected { reason, .. } => {
                    panic!("disconnected during config: {reason}")
                }
                _ => {}
            }
        }
        assert!(Instant::now() < deadline, "timed out waiting for config");
        std::thread::sleep(Duration::from_millis(10));
    }

    // Commit generation 2 (new tag membership + new data map) before placement runs.
    let mut reloaded_sync = SyncData::empty();
    reloaded_sync.tags.registries.push(RegistryTags {
        registry: "minecraft:item".into(),
        tags: vec![TagEntry {
            name: "test:fuels".into(),
            ids: vec![1, 2],
        }],
    });
    // A clock remap refusal still installs the reloaded registries.
    let _ = host.hub.replace_sync(Arc::new(reloaded_sync));
    let mut reloaded_maps = BTreeMap::new();
    reloaded_maps.insert(
        "minecraft:item".to_owned(),
        vec![(
            "chemlib:fuel".to_owned(),
            vec![
                ("minecraft:coal".to_owned(), Tag::Int(100)),
                ("minecraft:stick".to_owned(), Tag::Int(200)),
            ],
        )],
    );
    data_map_net::serve(Some(Arc::new(SyncedDataMapsSnapshot {
        registries: reloaded_maps,
    })));

    // Now drive placement and record play packets in arrival order.
    let mut saw_reloaded_tags = false;
    let mut saw_maps_after_tags = false;
    let deadline = Instant::now() + Duration::from_secs(15);
    while !saw_maps_after_tags {
        host.tick();
        for receipt in session.poll() {
            let (event, _credit) = receipt.into_parts();
            match event {
                Event::Disconnected { reason, .. } => panic!("disconnected in play: {reason}"),
                Event::Packet(packet) => match *packet {
                    play::Clientbound::UpdateTags(tags) => {
                        if tags.registries.iter().any(|reg| {
                            reg.registry == "minecraft:item"
                                && reg
                                    .tags
                                    .iter()
                                    .any(|t| t.name == "test:fuels" && t.ids == vec![1, 2])
                        }) {
                            saw_reloaded_tags = true;
                        }
                    }
                    play::Clientbound::CustomPayload(p)
                        if p.channel == data_map_net::SYNC_CHANNEL =>
                    {
                        let (registry, maps) = data_map_net::decode_sync_payload(&p.data).unwrap();
                        if registry == "minecraft:item" {
                            assert!(
                                saw_reloaded_tags,
                                "reloaded UpdateTags must arrive before sunrise:data_map_sync"
                            );
                            assert_eq!(
                                maps["chemlib:fuel"],
                                vec![
                                    ("minecraft:coal".to_owned(), Tag::Int(100)),
                                    ("minecraft:stick".to_owned(), Tag::Int(200)),
                                ]
                            );
                            saw_maps_after_tags = true;
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for paired UpdateTags + sunrise:data_map_sync"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Client missing a `DataMapSync::Required` map disconnects naming the map
/// (`ClientRegistryManager.handleKnownDataMaps`).
#[test]
#[ignore = "daily"]
fn required_map_missing_on_client_disconnects_naming_map() {
    let _publication = data_map_net::isolate_server_publication();
    let server_known =
        LocalDataMaps::from_entries(vec![known("minecraft:item", "chemlib:fuel", true)]);
    let client_known = LocalDataMaps::from_entries(vec![]);

    let (_resources, data) = Resources::new("data-map-sync", "missing-required");
    let mut host = Host::start(SyncData::empty(), "Data map sync", server_known);
    let session = connect(host.port(), "MissingRequired", &data, client_known);
    let reason = drive_join(&mut host, &session).unwrap_err();
    assert!(
        reason.contains("chemlib:fuel") && reason.contains("minecraft:item"),
        "expected disconnect naming chemlib:fuel (minecraft:item), got: {reason}"
    );
}

/// Sunrise client requiring a `DataMapSync::Required` map absent on an optional-only server
/// disconnects naming the map (`ClientRegistryManager.handleKnownDataMaps`).
#[test]
#[ignore = "daily"]
fn client_required_map_missing_on_optional_server_disconnects_naming_map() {
    let _publication = data_map_net::isolate_server_publication();
    let server_known =
        LocalDataMaps::from_entries(vec![known("minecraft:item", "chemlib:opt_hint", false)]);
    let client_known =
        LocalDataMaps::from_entries(vec![known("minecraft:item", "boiler:heat", true)]);

    let (_resources, data) = Resources::new("data-map-sync", "client-required-missing-on-server");
    let mut host = Host::start(SyncData::empty(), "Data map sync", server_known);
    let session = connect(host.port(), "ClientNeedsHeat", &data, client_known);
    let reason = drive_join(&mut host, &session).unwrap_err();
    assert!(
        reason.contains("boiler:heat") && reason.contains("minecraft:item"),
        "expected disconnect naming boiler:heat (minecraft:item), got: {reason}"
    );
}

/// Vanilla client joining a server with a `DataMapSync::Required` map is disconnected
/// with a plain message naming the map (`RegistryDataMapNegotiation.run:37-50`).
#[test]
#[ignore = "daily"]
fn required_map_disconnects_vanilla_client() {
    let _publication = data_map_net::isolate_server_publication();
    let server_known =
        LocalDataMaps::from_entries(vec![known("minecraft:item", "chemlib:fuel", true)]);

    let net = NetConfig {
        announce: false,
        ..NetConfig::loopback(0, "Vanilla required data map".into(), 8)
    };
    let lan = Lan::start_with_data_maps(Arc::new(SyncData::empty()), net, server_known).unwrap();
    let mut c = connect_vanilla_to_config(lan.port, "Vanilla");
    let reason = loop {
        let (id, payload) = c.recv().unwrap();
        match cfg::Clientbound::decode(id, &payload).unwrap() {
            cfg::Clientbound::SelectKnownPacks(_) => c
                .send(
                    &cfg::Serverbound::SelectKnownPacks(cfg::SelectKnownPacks { packs: vec![] })
                        .encode(),
                )
                .unwrap(),
            cfg::Clientbound::Disconnect(d) => {
                break sunrise_protocol::text::plain(&d.reason, &Default::default());
            }
            cfg::Clientbound::FinishConfiguration(_) => {
                panic!("vanilla client must be disconnected when server has mandatory data maps");
            }
            _ => {}
        }
    };
    assert!(
        reason.contains("chemlib:fuel") && reason.contains("minecraft:item"),
        "expected disconnect naming chemlib:fuel (minecraft:item), got: {reason}"
    );
}

/// Optional-only server with a published optional row allows both a vanilla client and a Sunrise
/// client without the map to enter play without receiving `sunrise:data_map_sync`.
#[test]
#[ignore = "daily"]
fn optional_only_server_allows_vanilla_client_and_sunrise_client_without_map() {
    let _publication = data_map_net::isolate_server_publication();
    let server_known =
        LocalDataMaps::from_entries(vec![known("minecraft:item", "chemlib:opt_hint", false)]);
    let client_known = LocalDataMaps::from_entries(vec![]);

    let mut published = BTreeMap::new();
    published.insert(
        "minecraft:item".to_owned(),
        vec![(
            "chemlib:opt_hint".to_owned(),
            vec![("minecraft:coal".to_owned(), Tag::Int(42))],
        )],
    );
    data_map_net::serve(Some(Arc::new(SyncedDataMapsSnapshot {
        registries: published,
    })));

    // 1. Sunrise client without the optional map joins cleanly into play and receives no sync.
    let (_resources, data) = Resources::new("data-map-sync", "optional-only");
    let mut host = Host::start(SyncData::empty(), "Data map sync", server_known);
    let session = connect(host.port(), "NoModSunrise", &data, client_known);
    let pending =
        drive_join(&mut host, &session).expect("Sunrise client without optional map must join");
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut saw_commands = false;
    for packet in pending {
        match packet {
            play::Clientbound::CustomPayload(p) if p.channel == data_map_net::SYNC_CHANNEL => {
                panic!(
                    "Sunrise client without optional map must not receive sunrise:data_map_sync"
                );
            }
            play::Clientbound::Commands(_) => saw_commands = true,
            _ => {}
        }
    }
    while !saw_commands {
        host.tick();
        for receipt in session.poll() {
            let (event, _credit) = receipt.into_parts();
            match event {
                Event::Disconnected { reason, .. } => {
                    panic!("Sunrise client without optional map disconnected in play: {reason}");
                }
                Event::Packet(packet) => match *packet {
                    play::Clientbound::CustomPayload(p)
                        if p.channel == data_map_net::SYNC_CHANNEL =>
                    {
                        panic!(
                            "Sunrise client without optional map must not receive sunrise:data_map_sync"
                        );
                    }
                    play::Clientbound::Commands(_) => saw_commands = true,
                    _ => {}
                },
                _ => {}
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for play Commands on Sunrise client"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    // 2. Vanilla client joins cleanly into play without receiving sunrise:data_map_known or sync.
    let mut c = connect_vanilla_to_config(host.port(), "VanillaOpt");
    loop {
        let (id, payload) = c.recv().unwrap();
        match cfg::Clientbound::decode(id, &payload).unwrap() {
            cfg::Clientbound::SelectKnownPacks(_) => c
                .send(
                    &cfg::Serverbound::SelectKnownPacks(cfg::SelectKnownPacks { packs: vec![] })
                        .encode(),
                )
                .unwrap(),
            cfg::Clientbound::CustomPayload(p) if p.channel == data_map_net::KNOWN_CHANNEL => {
                panic!("vanilla client must not receive sunrise:data_map_known");
            }
            cfg::Clientbound::Disconnect(d) => {
                panic!("vanilla client must not be disconnected: {:?}", d.reason);
            }
            cfg::Clientbound::FinishConfiguration(_) => {
                c.send(&cfg::Serverbound::FinishConfiguration(Empty).encode())
                    .unwrap();
                break;
            }
            _ => {}
        }
    }
    c.reader
        .set_read_timeout(Some(Duration::from_millis(25)))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut saw_login = false;
    loop {
        host.tick();
        match c.recv() {
            Ok((id, payload)) => match play::Clientbound::decode(id, &payload).unwrap() {
                play::Clientbound::Login(_) => saw_login = true,
                play::Clientbound::CustomPayload(p) if p.channel == data_map_net::SYNC_CHANNEL => {
                    panic!("vanilla client must not receive sunrise:data_map_sync");
                }
                play::Clientbound::Commands(_) => break,
                _ => {}
            },
            Err(err) if err.is_timed_out() => {
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for vanilla play Commands"
                );
            }
            Err(err) => panic!("unexpected play recv error for vanilla client: {err}"),
        }
    }
    assert!(saw_login, "vanilla client must receive play Login");
}

fn connect_sunrise_raw(port: u16, name: &str) -> sunrise_protocol::connection::Connection {
    use sunrise_protocol::{
        PROTOCOL_VERSION,
        connection::Connection,
        crypto::offline_uuid,
        packets::{configuration::ClientInformation, handshake, login},
    };
    let mut c = Connection::connect("127.0.0.1", port, Duration::from_secs(5)).unwrap();
    c.reader
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    c.send(
        &handshake::Serverbound::Intention(handshake::Intention {
            protocol: PROTOCOL_VERSION,
            host: "127.0.0.1".into(),
            port,
            intent: handshake::LOGIN,
        })
        .encode(),
    )
    .unwrap();
    c.send(
        &login::Serverbound::Hello(login::ServerHello {
            name: name.into(),
            uuid: offline_uuid(name),
        })
        .encode(),
    )
    .unwrap();
    loop {
        let (id, payload) = c.recv().unwrap();
        match login::Clientbound::decode(id, &payload).unwrap() {
            login::Clientbound::Compression(p) => c.set_compression(p.threshold),
            login::Clientbound::LoginFinished(_) => {
                c.send(&login::Serverbound::LoginAcknowledged(Empty).encode())
                    .unwrap();
                break;
            }
            other => panic!("unexpected login packet {other:?}"),
        }
    }
    c.send(&cfg::Serverbound::ClientInformation(ClientInformation::new(4)).encode())
        .unwrap();
    let mut brand = sunrise_core::vanilla_bytes::Writer::new();
    brand.string("sunrise");
    c.send(
        &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
            channel: "minecraft:brand".into(),
            data: brand.data,
        })
        .encode(),
    )
    .unwrap();
    c.send(
        &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
            channel: sunrise_protocol::mod_list::CHANNEL.into(),
            data: sunrise_protocol::mod_list::encode(&[]),
        })
        .encode(),
    )
    .unwrap();
    c
}

/// A combined `sunrise:data_map_sync` snapshot larger than vanilla's 1 MiB discard cap
/// syncs over real loopback without disconnecting the client (#7122).
#[test]
#[ignore = "daily"]
fn large_combined_snapshot_above_one_mib_syncs_over_loopback() {
    use sunrise_protocol::packets::custom_payload::CLIENTBOUND_LIMIT;

    let _publication = data_map_net::isolate_server_publication();
    let entries = LocalDataMaps::from_entries(vec![
        known("minecraft:block", "neoforge:flammable", false),
        known("minecraft:block", "neoforge:oxidizables", false),
    ]);

    let flammable: Vec<(String, Tag)> = (0..20_000)
        .map(|i| {
            (
                format!("test:block_{i:05}"),
                Tag::compound([("ignite_odds", Tag::Int(5)), ("burn_odds", Tag::Int(20))]),
            )
        })
        .collect();
    let oxidizables = vec![(
        "test:copper_0".to_owned(),
        Tag::compound([("next_oxidation_stage", Tag::String("test:copper_1".into()))]),
    )];
    let wire_preview = data_map_net::encode_sync_payload(
        "minecraft:block",
        &[
            ("neoforge:flammable".to_owned(), flammable.clone()),
            ("neoforge:oxidizables".to_owned(), oxidizables.clone()),
        ],
    )
    .unwrap();
    assert!(
        wire_preview.len() > CLIENTBOUND_LIMIT,
        "test fixture must exceed 1 MiB discard cap (got {} bytes)",
        wire_preview.len()
    );

    let mut registries = BTreeMap::new();
    registries.insert(
        "minecraft:block".to_owned(),
        vec![
            ("neoforge:flammable".to_owned(), flammable),
            ("neoforge:oxidizables".to_owned(), oxidizables),
        ],
    );
    data_map_net::serve(Some(Arc::new(SyncedDataMapsSnapshot { registries })));

    let (_resources, data) = Resources::new("data-map-sync", "large-snapshot");
    let mut host = Host::start(SyncData::empty(), "Data map large sync", entries.clone());
    let session = connect(host.port(), "LargeSyncClient", &data, entries);
    let mut pending = drive_join(&mut host, &session).expect("client must join");
    let synced = wait_data_map_sync(&mut host, &session, &mut pending, "minecraft:block");
    assert_eq!(synced["neoforge:flammable"].len(), 20_000);
    assert_eq!(synced["neoforge:oxidizables"].len(), 1);
}

/// A peer that does not negotiate the data-map channel (even if it sends `brand = "sunrise"`)
/// is disconnected when the server has mandatory maps, and completes configuration immediately
/// without receiving `sunrise:data_map_known` when the server has only optional maps (#7122).
#[test]
#[ignore = "daily"]
fn negotiation_without_channel_disconnects_on_mandatory_and_skips_on_optional() {
    use sunrise_protocol::payload_negotiation::{Control, Manifest};

    let _publication = data_map_net::isolate_server_publication();
    let empty_offer = Control::Offer(Manifest::builder().finish().unwrap())
        .encode()
        .unwrap();

    // 1. Mandatory map on server + peer without data-map channel => disconnect naming map.
    let mandatory_known =
        LocalDataMaps::from_entries(vec![known("minecraft:item", "chemlib:fuel", true)]);
    let net = NetConfig {
        announce: false,
        ..NetConfig::loopback(0, "No channel mandatory".into(), 8)
    };
    let lan = Lan::start_with_data_maps(Arc::new(SyncData::empty()), net, mandatory_known).unwrap();
    let mut c = connect_sunrise_raw(lan.port, "NoChanMand");
    let mut offered = false;
    let reason = loop {
        let (id, payload) = c.recv().unwrap();
        match cfg::Clientbound::decode(id, &payload).unwrap() {
            cfg::Clientbound::CustomPayload(p)
                if p.channel == sunrise_protocol::payload_negotiation::CHANNEL && !offered =>
            {
                offered = true;
                c.send(
                    &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                        channel: sunrise_protocol::payload_negotiation::CHANNEL.into(),
                        data: empty_offer.clone(),
                    })
                    .encode(),
                )
                .unwrap();
            }
            cfg::Clientbound::SelectKnownPacks(_) => c
                .send(
                    &cfg::Serverbound::SelectKnownPacks(cfg::SelectKnownPacks { packs: vec![] })
                        .encode(),
                )
                .unwrap(),
            cfg::Clientbound::Ping(p) => c.send(&cfg::Serverbound::Pong(p).encode()).unwrap(),
            cfg::Clientbound::CustomPayload(p) if p.channel == data_map_net::KNOWN_CHANNEL => {
                panic!("peer without data-map channel must not receive sunrise:data_map_known");
            }
            cfg::Clientbound::Disconnect(d) => {
                break sunrise_protocol::text::plain(&d.reason, &Default::default());
            }
            cfg::Clientbound::FinishConfiguration(_) => {
                panic!("peer without data-map channel must be disconnected on mandatory map");
            }
            _ => {}
        }
    };
    assert!(
        reason.contains("chemlib:fuel") && reason.contains("minecraft:item"),
        "expected disconnect naming chemlib:fuel (minecraft:item), got: {reason}"
    );

    // 2. Optional maps only + peer without data-map channel => skips negotiation and finishes.
    let optional_known =
        LocalDataMaps::from_entries(vec![known("minecraft:item", "chemlib:opt_hint", false)]);
    let net = NetConfig {
        announce: false,
        ..NetConfig::loopback(0, "No channel optional".into(), 8)
    };
    let lan = Lan::start_with_data_maps(Arc::new(SyncData::empty()), net, optional_known).unwrap();
    let mut c = connect_sunrise_raw(lan.port, "NoChanOpt");
    let mut offered = false;
    loop {
        let (id, payload) = c.recv().unwrap();
        match cfg::Clientbound::decode(id, &payload).unwrap() {
            cfg::Clientbound::CustomPayload(p)
                if p.channel == sunrise_protocol::payload_negotiation::CHANNEL && !offered =>
            {
                offered = true;
                c.send(
                    &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                        channel: sunrise_protocol::payload_negotiation::CHANNEL.into(),
                        data: empty_offer.clone(),
                    })
                    .encode(),
                )
                .unwrap();
            }
            cfg::Clientbound::SelectKnownPacks(_) => c
                .send(
                    &cfg::Serverbound::SelectKnownPacks(cfg::SelectKnownPacks { packs: vec![] })
                        .encode(),
                )
                .unwrap(),
            cfg::Clientbound::Ping(p) => c.send(&cfg::Serverbound::Pong(p).encode()).unwrap(),
            cfg::Clientbound::CustomPayload(p) if p.channel == data_map_net::KNOWN_CHANNEL => {
                panic!("peer without data-map channel must not receive sunrise:data_map_known");
            }
            cfg::Clientbound::Disconnect(d) => {
                panic!(
                    "peer without data-map channel must not be disconnected on optional-only server: {:?}",
                    d.reason
                );
            }
            cfg::Clientbound::FinishConfiguration(_) => break,
            _ => {}
        }
    }
}

/// On an optional-only server, a peer that negotiates the data-map channel receives
/// `sunrise:data_map_known` and the server waits for `sunrise:data_map_known_reply` before
/// sending `RegistryData` or `FinishConfiguration` (`RegistryDataMapNegotiation.run`, #7122).
#[test]
#[ignore = "daily"]
fn negotiation_with_channel_on_optional_only_server_waits_for_reply_before_registries() {
    assert_negotiated_map_sync(known("minecraft:item", "chemlib:opt_hint", false), None);
}

/// A reply that drops a required map after the first answer was validated cannot change
/// which map reaches play (`RegistryManager.handleKnownDataMapsReply`, #7122).
#[test]
#[ignore = "daily"]
fn duplicate_known_data_maps_reply_cannot_replace_validated_answer() {
    assert_negotiated_map_sync(
        known("minecraft:item", "chemlib:fuel", true),
        Some(data_map_net::KnownDataMaps::new()),
    );
}

fn assert_negotiated_map_sync(map: KnownEntry, late_reply: Option<data_map_net::KnownDataMaps>) {
    use sunrise_protocol::payload_negotiation::{Control, Flow, Manifest, RegistrationPhase};

    let _publication = data_map_net::isolate_server_publication();
    let inventory = LocalDataMaps::from_entries(vec![map.clone()]);
    let mut published = BTreeMap::new();
    published.insert(
        map.registry.clone(),
        vec![(
            map.map_id.clone(),
            vec![("minecraft:coal".to_owned(), Tag::Int(77))],
        )],
    );
    data_map_net::serve(Some(Arc::new(SyncedDataMapsSnapshot {
        registries: published,
    })));

    let mut host = Host::start(SyncData::empty(), "Data map reply", inventory);
    let mut c = connect_sunrise_raw(host.port(), "DataMapReply");
    let mut manifest = Manifest::builder();
    manifest
        .register(
            RegistrationPhase::Configuration,
            data_map_net::KNOWN_CHANNEL,
            Flow::ToClient,
            "1",
            true,
        )
        .unwrap();
    manifest
        .register(
            RegistrationPhase::Configuration,
            data_map_net::KNOWN_REPLY_CHANNEL,
            Flow::ToServer,
            "1",
            true,
        )
        .unwrap();
    manifest
        .register(
            RegistrationPhase::Play,
            data_map_net::SYNC_CHANNEL,
            Flow::ToClient,
            "1",
            true,
        )
        .unwrap();
    let offer = Control::Offer(manifest.finish().unwrap()).encode().unwrap();
    let mut offered = false;

    // Wait for `sunrise:data_map_known` without replying yet.
    loop {
        let (id, payload) = c.recv().unwrap();
        match cfg::Clientbound::decode(id, &payload).unwrap() {
            cfg::Clientbound::CustomPayload(p)
                if p.channel == sunrise_protocol::payload_negotiation::CHANNEL && !offered =>
            {
                offered = true;
                c.send(
                    &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                        channel: sunrise_protocol::payload_negotiation::CHANNEL.into(),
                        data: offer.clone(),
                    })
                    .encode(),
                )
                .unwrap();
            }
            cfg::Clientbound::SelectKnownPacks(_) => c
                .send(
                    &cfg::Serverbound::SelectKnownPacks(cfg::SelectKnownPacks { packs: vec![] })
                        .encode(),
                )
                .unwrap(),
            cfg::Clientbound::Ping(p) => c.send(&cfg::Serverbound::Pong(p).encode()).unwrap(),
            cfg::Clientbound::CustomPayload(p) if p.channel == data_map_net::KNOWN_CHANNEL => {
                let entries = data_map_net::decode_known(&p.data).unwrap();
                assert_eq!(entries.as_slice(), std::slice::from_ref(&map));
                break;
            }
            cfg::Clientbound::RegistryData(_) | cfg::Clientbound::FinishConfiguration(_) => {
                panic!("server sent registries/finish before sunrise:data_map_known");
            }
            _ => {}
        }
    }

    // Server must wait for `sunrise:data_map_known_reply` before sending registries or finish.
    c.reader
        .set_read_timeout(Some(Duration::from_millis(150)))
        .unwrap();
    match c.recv() {
        Err(err) if err.is_timed_out() => {}
        Ok((id, payload)) => {
            let pkt = cfg::Clientbound::decode(id, &payload).unwrap();
            panic!("server must wait for sunrise:data_map_known_reply before sending {pkt:?}");
        }
        Err(err) => panic!("unexpected recv error while checking wait: {err}"),
    }

    // Send the first answer and wait for the server to finish validating it.
    c.reader
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let mut reply_maps = data_map_net::KnownDataMaps::new();
    reply_maps
        .entry(map.registry.clone())
        .or_default()
        .insert(map.map_id.clone());
    let encode_reply = |reply| {
        cfg::Serverbound::CustomPayload(cfg::CustomPayload {
            channel: data_map_net::KNOWN_REPLY_CHANNEL.into(),
            data: data_map_net::encode_known_reply(reply).unwrap(),
        })
        .try_encode()
        .unwrap()
    };
    c.send(&encode_reply(&reply_maps)).unwrap();

    loop {
        let (id, payload) = c.recv().unwrap();
        match cfg::Clientbound::decode(id, &payload).unwrap() {
            cfg::Clientbound::FinishConfiguration(_) => {
                if let Some(reply) = &late_reply {
                    // Send the duplicate while the server is still in configuration.
                    c.send(&encode_reply(reply)).unwrap();
                }
                c.send(&cfg::Serverbound::FinishConfiguration(Empty).encode())
                    .unwrap();
                break;
            }
            cfg::Clientbound::Disconnect(d) => {
                panic!("unexpected disconnect after known_reply: {:?}", d.reason);
            }
            _ => {}
        }
    }

    c.reader
        .set_read_timeout(Some(Duration::from_millis(25)))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        host.tick();
        match c.recv() {
            Ok((id, payload)) => {
                if let play::Clientbound::CustomPayload(p) =
                    play::Clientbound::decode(id, &payload).unwrap()
                    && p.channel == data_map_net::SYNC_CHANNEL
                {
                    let (registry, maps) = data_map_net::decode_sync_payload(&p.data).unwrap();
                    assert_eq!(registry, map.registry);
                    assert_eq!(
                        maps[&map.map_id],
                        vec![("minecraft:coal".to_owned(), Tag::Int(77))]
                    );
                    break;
                }
            }
            Err(err) if err.is_timed_out() => {
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for sunrise:data_map_sync governed by the first reply"
                );
            }
            Err(err) => panic!("unexpected play recv error: {err}"),
        }
    }
}

/// Partial/asymmetric channel offers must be gated by all three negotiated data-map channels
/// (`KNOWN_CHANNEL`, `KNOWN_REPLY_CHANNEL`, and Play `SYNC_CHANNEL`):
/// 1. Offering `KNOWN_CHANNEL` without `KNOWN_REPLY_CHANNEL` is treated as non-capable:
///    mandatory server disconnects naming the required map without sending `KNOWN_CHANNEL`.
/// 2. Offering `KNOWN_CHANNEL` + `KNOWN_REPLY_CHANNEL` without Play `SYNC_CHANNEL` is also
///    treated as non-capable: mandatory server disconnects naming the required map without
///    sending `KNOWN_CHANNEL`, and an optional-only server skips `KNOWN_CHANNEL` and sends
///    NO `sunrise:data_map_sync` packet in Play (#7122).
#[test]
#[ignore = "daily"]
fn asymmetric_channel_offer_gates_negotiation_and_play_sync() {
    use sunrise_protocol::payload_negotiation::{Control, Flow, Manifest, RegistrationPhase};

    let _publication = data_map_net::isolate_server_publication();
    let mandatory_known =
        LocalDataMaps::from_entries(vec![known("minecraft:item", "chemlib:fuel", true)]);
    let optional_known =
        LocalDataMaps::from_entries(vec![known("minecraft:item", "chemlib:opt_hint", false)]);
    let mut published = BTreeMap::new();
    published.insert(
        "minecraft:item".to_owned(),
        vec![(
            "chemlib:opt_hint".to_owned(),
            vec![("minecraft:coal".to_owned(), Tag::Int(77))],
        )],
    );
    data_map_net::serve(Some(Arc::new(SyncedDataMapsSnapshot {
        registries: published,
    })));

    let assert_mandatory_refused = |offer: &[u8], host_name: &str, peer_name: &str| {
        let host_req = Host::start(SyncData::empty(), host_name, mandatory_known.clone());
        let mut c_req = connect_sunrise_raw(host_req.port(), peer_name);
        let mut offered = false;
        loop {
            let (id, payload) = c_req.recv().unwrap();
            match cfg::Clientbound::decode(id, &payload).unwrap() {
                cfg::Clientbound::CustomPayload(p)
                    if p.channel == sunrise_protocol::payload_negotiation::CHANNEL && !offered =>
                {
                    offered = true;
                    c_req
                        .send(
                            &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                                channel: sunrise_protocol::payload_negotiation::CHANNEL.into(),
                                data: offer.to_vec(),
                            })
                            .encode(),
                        )
                        .unwrap();
                }
                cfg::Clientbound::SelectKnownPacks(_) => c_req
                    .send(
                        &cfg::Serverbound::SelectKnownPacks(cfg::SelectKnownPacks {
                            packs: vec![],
                        })
                        .encode(),
                    )
                    .unwrap(),
                cfg::Clientbound::Ping(p) => {
                    c_req.send(&cfg::Serverbound::Pong(p).encode()).unwrap()
                }
                cfg::Clientbound::CustomPayload(p) if p.channel == data_map_net::KNOWN_CHANNEL => {
                    panic!("{peer_name} must not receive KNOWN_CHANNEL without all 3 channels");
                }
                cfg::Clientbound::Disconnect(d) => {
                    let text = sunrise_protocol::text::plain(&d.reason, &Default::default());
                    assert!(
                        text.contains("chemlib:fuel"),
                        "expected mandatory map refusal for {peer_name}, got: {text}"
                    );
                    break;
                }
                _ => {}
            }
        }
    };

    // 1. Half-duplex offer (`KNOWN_CHANNEL` only, no `KNOWN_REPLY_CHANNEL`) on mandatory server.
    let mut known_only_manifest = Manifest::builder();
    known_only_manifest
        .register(
            RegistrationPhase::Configuration,
            data_map_net::KNOWN_CHANNEL,
            Flow::ToClient,
            "1",
            true,
        )
        .unwrap();
    let known_only_offer = Control::Offer(known_only_manifest.finish().unwrap())
        .encode()
        .unwrap();
    assert_mandatory_refused(&known_only_offer, "Half-duplex req", "HalfDuplexReq");

    // 2. Configuration channels negotiated, Play `SYNC_CHANNEL` omitted:
    //    - mandatory server refuses without sending `KNOWN_CHANNEL`;
    //    - optional-only server skips `KNOWN_CHANNEL`, enters Play, and sends no `SYNC_CHANNEL`.
    let mut cfg_only_manifest = Manifest::builder();
    cfg_only_manifest
        .register(
            RegistrationPhase::Configuration,
            data_map_net::KNOWN_CHANNEL,
            Flow::ToClient,
            "1",
            true,
        )
        .unwrap();
    cfg_only_manifest
        .register(
            RegistrationPhase::Configuration,
            data_map_net::KNOWN_REPLY_CHANNEL,
            Flow::ToServer,
            "1",
            true,
        )
        .unwrap();
    let cfg_only_offer = Control::Offer(cfg_only_manifest.finish().unwrap())
        .encode()
        .unwrap();
    assert_mandatory_refused(&cfg_only_offer, "Cfg-only req", "CfgOnlyReqPeer");

    let mut host_opt = Host::start(SyncData::empty(), "Cfg-only opt", optional_known);
    let mut c_opt = connect_sunrise_raw(host_opt.port(), "CfgOnlyPeer");
    let mut offered = false;
    loop {
        let (id, payload) = c_opt.recv().unwrap();
        match cfg::Clientbound::decode(id, &payload).unwrap() {
            cfg::Clientbound::CustomPayload(p)
                if p.channel == sunrise_protocol::payload_negotiation::CHANNEL && !offered =>
            {
                offered = true;
                c_opt
                    .send(
                        &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                            channel: sunrise_protocol::payload_negotiation::CHANNEL.into(),
                            data: cfg_only_offer.clone(),
                        })
                        .encode(),
                    )
                    .unwrap();
            }
            cfg::Clientbound::SelectKnownPacks(_) => c_opt
                .send(
                    &cfg::Serverbound::SelectKnownPacks(cfg::SelectKnownPacks { packs: vec![] })
                        .encode(),
                )
                .unwrap(),
            cfg::Clientbound::Ping(p) => c_opt.send(&cfg::Serverbound::Pong(p).encode()).unwrap(),
            cfg::Clientbound::CustomPayload(p) if p.channel == data_map_net::KNOWN_CHANNEL => {
                panic!(
                    "cfg-only peer without Play SYNC_CHANNEL must not receive KNOWN_CHANNEL on optional server"
                );
            }
            cfg::Clientbound::FinishConfiguration(_) => {
                c_opt
                    .send(&cfg::Serverbound::FinishConfiguration(Empty).encode())
                    .unwrap();
                break;
            }
            cfg::Clientbound::Disconnect(d) => {
                panic!("unexpected disconnect for cfg-only peer: {:?}", d.reason);
            }
            _ => {}
        }
    }

    c_opt
        .reader
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let mut saw_login = false;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        host_opt.tick();
        match c_opt.recv() {
            Ok((id, payload)) => match play::Clientbound::decode(id, &payload).unwrap() {
                play::Clientbound::Login(_) => saw_login = true,
                play::Clientbound::CustomPayload(p) if p.channel == data_map_net::SYNC_CHANNEL => {
                    panic!(
                        "peer that did not negotiate Play SYNC_CHANNEL must not receive sunrise:data_map_sync"
                    );
                }
                _ => {}
            },
            Err(err) if err.is_timed_out() => {
                if saw_login {
                    break;
                }
            }
            Err(err) => panic!("unexpected play recv error: {err}"),
        }
    }
    assert!(saw_login, "cfg-only peer must still enter play");
}
