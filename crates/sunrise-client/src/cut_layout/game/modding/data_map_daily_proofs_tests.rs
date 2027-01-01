//! End-to-end daily proofs for data maps across a real joined server/client pair and real `/reload`
//! (#7123, #1097):
//! 1. A client joins and reads a synced map through the typed client API; `ClientSync` fires.
//! 2. A `ServerOnly` map is absent on the client.
//! 3. A real `/reload` changes the map; the client sees the new rows and `ClientSync` fires again.
//! 4. A failed `/reload` changes nothing, on the server or the client.
#![cfg(all(test, feature = "client"))]

use std::{
    path::Path,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use mod_api::{
    DataMap, DataMapError, DataMapSync, DataMapsUpdateCause, DataMapsUpdatedEvent, DatapackField,
    DatapackFieldKind, DatapackRegistrySync, Hooks, Identifier, ItemKey, ModEntry, Registrar,
    RegistrationContext, ReloadContext, Tag,
};
use sunrise_client_gameplay::game::{
    ClientGame, ClientTurn, client_side::integrated_client::Integrated,
};
use sunrise_gameplay::game::{
    ServerGame,
    native_guest_turn_tests::open_fixture_hub,
    server_side::{
        ServerTurn,
        integrated::{Serving, run_test_owner_tasks},
        lan::Owner,
    },
};
use sunrise_gameplay_common::game::SideGame as _;
use sunrise_gameplay_common::game::tables::GameItems as _;
use sunrise_gameplay_common::game::test_fixtures::fixture_resident_column;
use sunrise_protocol::crypto::offline_uuid;
use sunrise_sim::ticket_levels::{PLAYER_SPAWN_RADIUS, SpawnTicketKind};
use {
    crate::game::server_side::native_entity_refs::tests::with_client_game,
    sunrise_gameplay::game::native_entity_refs::tests::with_game,
};

const TIMEOUT: Duration = Duration::from_secs(15);
const PLAYER: &str = "DataMapProof";

struct FuelMap;

impl DataMap for FuelMap {
    type Entry = ItemKey;
    type Value = i32;

    fn id(&self) -> &str {
        "proof:fuel"
    }

    fn decode(&self, value: &Tag) -> Option<i32> {
        match value {
            Tag::Int(v) => Some(*v),
            _ => None,
        }
    }

    fn sync(&self) -> DataMapSync {
        DataMapSync::Required
    }
}

struct SecretMap;

impl DataMap for SecretMap {
    type Entry = ItemKey;
    type Value = i32;

    fn id(&self) -> &str {
        "proof:secret"
    }

    fn decode(&self, value: &Tag) -> Option<i32> {
        match value {
            Tag::Int(v) => Some(*v),
            _ => None,
        }
    }
}

struct BlobMap;

impl DataMap for BlobMap {
    type Entry = ItemKey;
    type Value = String;

    fn id(&self) -> &str {
        "proof:blob"
    }

    fn decode(&self, value: &Tag) -> Option<String> {
        match value {
            Tag::String(s) => s.to_string().ok(),
            _ => None,
        }
    }

    fn sync(&self) -> DataMapSync {
        DataMapSync::Optional
    }
}

type ClientSyncSnapshot = (
    Result<Option<i32>, DataMapError>,
    Result<Option<i32>, DataMapError>,
    Result<Option<i32>, DataMapError>,
);

struct ProofMod {
    client_syncs: Arc<Mutex<Vec<ClientSyncSnapshot>>>,
}

#[mod_api::__subscriptions]
impl Hooks for ProofMod {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        r.register_data_map(FuelMap);
        r.register_data_map(SecretMap);
        r.register_data_map(BlobMap);
        r.declare_datapack_registry(
            "proof_spell",
            DatapackRegistrySync::ServerOnly,
            vec![DatapackField::required(
                "power",
                DatapackFieldKind::Int { min: 0, max: 100 },
            )],
        )
        .unwrap();
    }

    fn data_maps_updated(&self, context: &dyn ReloadContext, event: &mut DataMapsUpdatedEvent<'_>) {
        if event.registry == "minecraft:item" && event.cause == DataMapsUpdateCause::ClientSync {
            let coal = context
                .item_key(&Identifier::parse("minecraft:coal").unwrap())
                .unwrap();
            let stick = context
                .item_key(&Identifier::parse("minecraft:stick").unwrap())
                .unwrap();
            self.client_syncs.lock().unwrap().push((
                context.data_map(&coal, &FuelMap),
                context.data_map(&stick, &FuelMap),
                context.data_map(&coal, &SecretMap),
            ));
        }
    }
}

fn write(path: &Path, content: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn request(root: &Path) -> sunrise_gameplay::game::world_loading::WorldRequest {
    let mut request = sunrise_gameplay::game::world_loading::WorldRequest::new(
        "data-map-proofs",
        Some("data-map-proofs"),
        Some(1),
        true,
        None,
        Arc::new(sunrise_game_data::gamerules::RuleRegistry::vanilla()),
    )
    .unwrap();
    request.save_root = root.to_owned();
    request
}

fn item(host: &dyn mod_api::Host, id: &str) -> ItemKey {
    host.item_key(&Identifier::parse(id).unwrap()).unwrap()
}

fn pump_once(
    server: &mut ServerGame<'_>,
    slp: &mut ServerTurn,
    client: &mut ClientGame<'_>,
    clp: &mut ClientTurn,
) {
    run_test_owner_tasks(server, slp, &mut |_, _| panic!("unexpected client handoff"));
    server.tick_server(slp, true).unwrap();
    client.poll_remote(clp).unwrap();
}

fn pump_until(
    server: &mut ServerGame<'_>,
    slp: &mut ServerTurn,
    client: &mut ClientGame<'_>,
    clp: &mut ClientTurn,
    mut done: impl FnMut(&ClientGame<'_>, &ClientTurn) -> bool,
) {
    let deadline = Instant::now() + TIMEOUT;
    while !done(client, clp) {
        assert!(Instant::now() < deadline, "timed out waiting for client");
        pump_once(server, slp, client, clp);
        std::thread::yield_now();
    }
}

fn with_joined_data_map_pair(
    test_path: &str,
    test: impl FnOnce(
        &Path,
        &mut ServerGame<'_>,
        &mut ServerTurn,
        &mut ClientGame<'_>,
        &mut ClientTurn,
        &Arc<Mutex<Vec<ClientSyncSnapshot>>>,
    ),
) {
    sunrise_gameplay_common::game::in_own_process(test_path, || {
        let _data_map_publication = sunrise_sim::data_map_net::isolate_server_publication();
        let _datapack_publication = sunrise_sim::datapack_net::isolate_server_publication();
        let scratch = tempfile::tempdir().unwrap();
        let pack = scratch.path().join("datapacks/proof");
        write(
            &pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"data-map-proof","min_format":94,"max_format":94}}"#,
        );
        write(
            &scratch.path().join("datapacks.json"),
            r#"{"enabled":["vanilla","file/proof"],"disabled":[]}"#,
        );
        write(
            &pack.join("data/proof/data_maps/item/fuel.json"),
            r#"{"values":{"minecraft:coal":10,"minecraft:stick":5}}"#,
        );
        write(
            &pack.join("data/proof/data_maps/item/secret.json"),
            r#"{"values":{"minecraft:coal":999}}"#,
        );
        write(
            &pack.join("data/proof/proof/proof_spell/spark.json"),
            r#"{"power":1}"#,
        );

        let client_syncs = Arc::new(Mutex::new(Vec::new()));
        let probe = ProofMod {
            client_syncs: client_syncs.clone(),
        };
        mod_platform::testing::with_mods(
            vec![ModEntry::new("proof", Box::new(probe))].into(),
            || {
                with_client_game(|client| {
                    client.with_here(|client, clp| {
                        with_game(|server| {
                            server.with_turn(|server, slp| {
                                server.load_world(slp, request(scratch.path())).unwrap();
                                for z in -PLAYER_SPAWN_RADIUS..=PLAYER_SPAWN_RADIUS {
                                    for x in -PLAYER_SPAWN_RADIUS..=PLAYER_SPAWN_RADIUS {
                                        let key = (x, z);
                                        fixture_resident_column(&mut slp.common.lv.world, key);
                                        Arc::make_mut(
                                            slp.common.lv.world.chunks.get_mut(&key).unwrap(),
                                        )
                                        .lit = true;
                                    }
                                }
                                let mut saved = server.level.clone();
                                saved.position = Some([0.5, 64.0, 0.5]);
                                saved.dimension = slp.common.lv.dim().id().to_owned();
                                saved.player_extra = Some(saved.player_tag(server.res.items()));
                                slp.lv
                                    .chunk_ticking
                                    .tickets
                                    .add_spawn((0, 0), SpawnTicketKind::Player);
                                open_fixture_hub(server, slp);
                                let owner = offline_uuid(PLAYER);
                                let (tasks, receiver) = mpsc::channel();
                                let mut integrated = Integrated::stopped_for_test();
                                integrated.tasks = tasks;
                                let mut serving = Serving::fixture(0);
                                serving.flags = integrated.flags.clone();
                                serving.tasks = receiver;
                                serving.owner = owner;
                                server.server.serving = Some(serving);
                                let host = server.server.lan.as_mut().unwrap();
                                host.hub.singleplayer_owner = Some(owner);
                                host.owner = Some(Owner {
                                    uuid: owner,
                                    saved: Some(Box::new(saved)),
                                });
                                let pipe = host.hub.lan.connect_local().unwrap();
                                client.join_world_rest().unwrap();
                                client.connect_local(clp, pipe, PLAYER).unwrap();
                                client.client.integrated = Some(integrated);

                                pump_until(server, slp, client, clp, |client, clp| {
                                    client.client.remote.as_ref().is_some_and(|remote| {
                                        remote.logged_in && remote.client_data_maps_received
                                    }) && clp.common.pl.player.is_some()
                                });

                                test(&pack, server, slp, client, clp, &client_syncs);
                            });
                        });
                    });
                });
            },
        );
    });
}

#[test]
#[ignore = "daily"]
fn client_join_reads_synced_data_map_through_typed_api_and_fires_client_sync() {
    with_joined_data_map_pair(
        "cut_layout::game::data_map_daily_proofs_tests::client_join_reads_synced_data_map_through_typed_api_and_fires_client_sync",
        |_pack, _server, _slp, client, clp, client_syncs| {
            let at = client.at_ref(clp);
            let coal = item(&at, "minecraft:coal");
            let stick = item(&at, "minecraft:stick");
            let stone = item(&at, "minecraft:stone");

            assert_eq!(coal.data(&at, &FuelMap), Ok(Some(10)));
            assert_eq!(stick.data(&at, &FuelMap), Ok(Some(5)));
            assert_eq!(stone.data(&at, &FuelMap), Ok(None));

            let syncs = client_syncs.lock().unwrap();
            assert_eq!(
                *syncs,
                vec![(Ok(Some(10)), Ok(Some(5)), Err(DataMapError::UnknownType))],
                "ClientSync must fire once on join with the synced rows readable"
            );
        },
    );
}

#[test]
#[ignore = "daily"]
fn server_only_data_map_is_absent_on_joined_client() {
    with_joined_data_map_pair(
        "cut_layout::game::data_map_daily_proofs_tests::server_only_data_map_is_absent_on_joined_client",
        |_pack, server, slp, client, clp, _client_syncs| {
            let server_at = server.at_ref(slp);
            let client_at = client.at_ref(clp);
            let server_coal = item(&server_at, "minecraft:coal");
            let client_coal = item(&client_at, "minecraft:coal");

            assert_eq!(
                server_coal.data(&server_at, &SecretMap),
                Ok(Some(999)),
                "server must still hold its ServerOnly map"
            );
            assert_eq!(
                client_coal.data(&client_at, &SecretMap),
                Err(DataMapError::UnknownType),
                "ServerOnly map must not be present on the client"
            );
            assert_eq!(
                mod_api::data_map_entries(&client_at, "minecraft:item", "proof:secret"),
                Err(DataMapError::UnknownType),
                "ServerOnly map entries must not be exposed on the client"
            );
        },
    );
}

#[test]
#[ignore = "daily"]
fn real_reload_updates_client_data_map_and_fires_client_sync_again() {
    with_joined_data_map_pair(
        "cut_layout::game::data_map_daily_proofs_tests::real_reload_updates_client_data_map_and_fires_client_sync_again",
        |pack, server, slp, client, clp, client_syncs| {
            let at = client.at_ref(clp);
            let coal = item(&at, "minecraft:coal");
            let stick = item(&at, "minecraft:stick");
            let diamond = item(&at, "minecraft:diamond");
            assert_eq!(coal.data(&at, &FuelMap), Ok(Some(10)));
            assert_eq!(stick.data(&at, &FuelMap), Ok(Some(5)));
            assert_eq!(client_syncs.lock().unwrap().len(), 1);

            write(
                &pack.join("data/proof/data_maps/item/fuel.json"),
                r#"{"values":{"minecraft:coal":42,"minecraft:diamond":7}}"#,
            );
            assert!(server.run_command(slp, "reload"));

            pump_until(server, slp, client, clp, |_, _| {
                client_syncs.lock().unwrap().len() >= 2
            });

            let server_at = server.at_ref(slp);
            let server_coal = item(&server_at, "minecraft:coal");
            let server_stick = item(&server_at, "minecraft:stick");
            let server_diamond = item(&server_at, "minecraft:diamond");
            assert_eq!(server_coal.data(&server_at, &FuelMap), Ok(Some(42)));
            assert_eq!(server_diamond.data(&server_at, &FuelMap), Ok(Some(7)));
            assert_eq!(server_stick.data(&server_at, &FuelMap), Ok(None));

            let at = client.at_ref(clp);
            assert_eq!(coal.data(&at, &FuelMap), Ok(Some(42)));
            assert_eq!(diamond.data(&at, &FuelMap), Ok(Some(7)));
            assert_eq!(stick.data(&at, &FuelMap), Ok(None));

            let syncs = client_syncs.lock().unwrap();
            assert_eq!(
                *syncs,
                vec![
                    (Ok(Some(10)), Ok(Some(5)), Err(DataMapError::UnknownType)),
                    (Ok(Some(42)), Ok(None), Err(DataMapError::UnknownType)),
                ],
                "ClientSync must fire again with the reloaded rows"
            );
        },
    );
}

#[test]
#[ignore = "daily"]
fn failed_reload_leaves_server_and_client_data_maps_unchanged() {
    with_joined_data_map_pair(
        "cut_layout::game::data_map_daily_proofs_tests::failed_reload_leaves_server_and_client_data_maps_unchanged",
        |pack, server, slp, client, clp, client_syncs| {
            let server_at = server.at_ref(slp);
            let client_at = client.at_ref(clp);
            let server_coal = item(&server_at, "minecraft:coal");
            let server_stick = item(&server_at, "minecraft:stick");
            let client_coal = item(&client_at, "minecraft:coal");
            let client_stick = item(&client_at, "minecraft:stick");
            assert_eq!(client_coal.data(&client_at, &FuelMap), Ok(Some(10)));
            assert_eq!(client_syncs.lock().unwrap().len(), 1);

            write(
                &pack.join("data/proof/data_maps/item/fuel.json"),
                r#"{"values":{"minecraft:coal":99}}"#,
            );
            write(
                &pack.join("data/proof/proof/proof_spell/spark.json"),
                "{bad json",
            );
            assert!(!server.run_command(slp, "reload"));

            for _ in 0..10 {
                pump_once(server, slp, client, clp);
                std::thread::sleep(Duration::from_millis(5));
            }

            let server_at = server.at_ref(slp);
            let client_at = client.at_ref(clp);
            assert_eq!(
                server_coal.data(&server_at, &FuelMap),
                Ok(Some(10)),
                "failed reload must keep the server's published rows"
            );
            assert_eq!(server_stick.data(&server_at, &FuelMap), Ok(Some(5)));
            assert_eq!(
                client_coal.data(&client_at, &FuelMap),
                Ok(Some(10)),
                "failed reload must keep the client's published rows"
            );
            assert_eq!(client_stick.data(&client_at, &FuelMap), Ok(Some(5)));
            assert_eq!(
                client_syncs.lock().unwrap().len(),
                1,
                "failed reload must not fire ClientSync"
            );
        },
    );
}

#[test]
#[ignore = "daily"]
fn large_snapshot_above_one_mib_syncs_and_replaces_on_joined_client() {
    with_joined_data_map_pair(
        "cut_layout::game::data_map_daily_proofs_tests::large_snapshot_above_one_mib_syncs_and_replaces_on_joined_client",
        |pack, server, slp, client, clp, client_syncs| {
            // Build a >1 MiB synced snapshot (~200 items x 6 KiB = ~1.2 MiB) and deliver it
            // through real `/reload` -> TCP -> joined client receive path -> typed mod API.
            let mut item_ids: Vec<String> = server
                .items()
                .items
                .keys()
                .map(ToString::to_string)
                .collect();
            item_ids.sort();
            item_ids.truncate(200);
            assert!(
                item_ids.len() == 200,
                "prepared resources must provide at least 200 items"
            );
            let big_value = "x".repeat(6 * 1024);
            let mut values = serde_json::Map::new();
            for id in &item_ids {
                values.insert(id.clone(), serde_json::Value::String(big_value.clone()));
            }
            let payload_json =
                serde_json::to_string(&serde_json::json!({ "values": values })).unwrap();
            assert!(
                payload_json.len() > sunrise_protocol::packets::custom_payload::CLIENTBOUND_LIMIT,
                "test snapshot must exceed vanilla's 1 MiB CLIENTBOUND_LIMIT"
            );
            write(
                &pack.join("data/proof/data_maps/item/blob.json"),
                &payload_json,
            );
            assert!(server.run_command(slp, "reload"));

            pump_until(server, slp, client, clp, |_, _| {
                client_syncs.lock().unwrap().len() >= 2
            });

            let at = client.at_ref(clp);
            let first = item(&at, &item_ids[0]);
            let last = item(&at, &item_ids[199]);
            assert_eq!(first.data(&at, &BlobMap), Ok(Some(big_value.clone())));
            assert_eq!(last.data(&at, &BlobMap), Ok(Some(big_value)));
            let entries = mod_api::data_map_entries(&at, "minecraft:item", "proof:blob").unwrap();
            assert_eq!(entries.len(), 200);

            // Second `/reload` replaces the >1 MiB snapshot with a single small row.
            write(
                &pack.join("data/proof/data_maps/item/blob.json"),
                r#"{"values":{"minecraft:coal":"replaced"}}"#,
            );
            assert!(server.run_command(slp, "reload"));

            pump_until(server, slp, client, clp, |_, _| {
                client_syncs.lock().unwrap().len() >= 3
            });

            let at = client.at_ref(clp);
            let coal = item(&at, "minecraft:coal");
            assert_eq!(coal.data(&at, &BlobMap), Ok(Some("replaced".to_owned())));
            let entries_after =
                mod_api::data_map_entries(&at, "minecraft:item", "proof:blob").unwrap();
            assert_eq!(entries_after.len(), 1);
            if item_ids[199] != "minecraft:coal" {
                assert_eq!(last.data(&at, &BlobMap), Ok(None));
            }
        },
    );
}
