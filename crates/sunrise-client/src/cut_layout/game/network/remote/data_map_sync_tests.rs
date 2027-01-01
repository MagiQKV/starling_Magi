use sunrise_core::nbt::Tag;
use sunrise_protocol::{
    buf::Reader,
    connection::Pipe,
    packets::{configuration as cfg, custom_payload::CLIENTBOUND_LIMIT, play::Clientbound},
};
use sunrise_sim::data_map_net::{SYNC_CHANNEL, encode_sync_payload};
use {
    crate::game::remote::tests::spawn_menu_test,
    crate::game::server_side::native_entity_refs::tests::with_client_game,
};

/// A combined `sunrise:data_map_sync` snapshot larger than vanilla's 1 MiB discard limit
/// passes the registered play clientbound codec, is applied by a real `Remote` client
/// without disconnecting, and is replaced atomically by a subsequent reload snapshot (#7122).
#[test]
#[ignore = "daily"]
fn remote_client_receives_and_replaces_combined_data_map_snapshot_above_one_mib() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::remote::tests::data_map_sync_tests::remote_client_receives_and_replaces_combined_data_map_snapshot_above_one_mib",
        || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (client, _server) = Pipe::pair();
                    game.connect_local(lp, client, "DataMapLargeSnapshot")
                        .unwrap();
                    spawn_menu_test(game, lp);

                    let flammable: Vec<(String, Tag)> = (0..20_000)
                        .map(|i| {
                            (
                                format!("test:block_{i:05}"),
                                Tag::compound([
                                    ("ignite_odds", Tag::Int(5)),
                                    ("burn_odds", Tag::Int(20)),
                                ]),
                            )
                        })
                        .collect();
                    let oxidizables = vec![(
                        "test:copper_0".to_owned(),
                        Tag::compound([(
                            "next_oxidation_stage",
                            Tag::String("test:copper_1".into()),
                        )]),
                    )];
                    let waxables = vec![(
                        "test:copper_0".to_owned(),
                        Tag::compound([("waxed", Tag::String("test:waxed_copper_0".into()))]),
                    )];

                    let data = encode_sync_payload(
                        "minecraft:block",
                        &[
                            ("neoforge:flammable".to_owned(), flammable),
                            ("neoforge:oxidizables".to_owned(), oxidizables),
                            ("neoforge:waxables".to_owned(), waxables),
                        ],
                    )
                    .unwrap();
                    assert!(
                        data.len() > CLIENTBOUND_LIMIT,
                        "combined snapshot must exceed 1 MiB discard cap (got {} bytes)",
                        data.len()
                    );

                    let wire = Clientbound::CustomPayload(cfg::CustomPayload {
                        channel: SYNC_CHANNEL.into(),
                        data,
                    })
                    .try_encode()
                    .unwrap();
                    let mut reader = Reader::new(&wire);
                    let id = reader.varint().unwrap();
                    let packet = Clientbound::decode(id, reader.rest()).unwrap();
                    game.apply_packet(lp, packet).unwrap();

                    {
                        let remote = game.client.remote.as_ref().unwrap();
                        assert!(remote.client_data_maps_received);
                        assert_eq!(
                            remote
                                .client_data_maps
                                .entries("minecraft:block", "neoforge:flammable")
                                .unwrap()
                                .len(),
                            20_000
                        );
                        assert_eq!(
                            remote
                                .client_data_maps
                                .value("minecraft:block", "neoforge:oxidizables", "test:copper_0")
                                .unwrap(),
                            Some(&Tag::compound([(
                                "next_oxidation_stage",
                                Tag::String("test:copper_1".into()),
                            )]))
                        );
                        assert_eq!(
                            remote
                                .client_data_maps
                                .value("minecraft:block", "neoforge:waxables", "test:copper_0")
                                .unwrap(),
                            Some(&Tag::compound([(
                                "waxed",
                                Tag::String("test:waxed_copper_0".into()),
                            )]))
                        );
                    }

                    // Atomic replacement: a subsequent snapshot replaces the whole registry view.
                    let replacement = encode_sync_payload(
                        "minecraft:block",
                        &[
                            (
                                "neoforge:flammable".to_owned(),
                                vec![(
                                    "test:block_00000".to_owned(),
                                    Tag::compound([
                                        ("ignite_odds", Tag::Int(10)),
                                        ("burn_odds", Tag::Int(40)),
                                    ]),
                                )],
                            ),
                            ("neoforge:oxidizables".to_owned(), vec![]),
                            ("neoforge:waxables".to_owned(), vec![]),
                        ],
                    )
                    .unwrap();
                    let wire = Clientbound::CustomPayload(cfg::CustomPayload {
                        channel: SYNC_CHANNEL.into(),
                        data: replacement,
                    })
                    .try_encode()
                    .unwrap();
                    let mut reader = Reader::new(&wire);
                    let id = reader.varint().unwrap();
                    let packet = Clientbound::decode(id, reader.rest()).unwrap();
                    game.apply_packet(lp, packet).unwrap();

                    let remote = game.client.remote.as_ref().unwrap();
                    assert_eq!(
                        remote
                            .client_data_maps
                            .entries("minecraft:block", "neoforge:flammable")
                            .unwrap()
                            .len(),
                        1
                    );
                    assert!(
                        remote
                            .client_data_maps
                            .value("minecraft:block", "neoforge:flammable", "test:block_19999")
                            .unwrap()
                            .is_none()
                    );
                    assert!(
                        remote
                            .client_data_maps
                            .entries("minecraft:block", "neoforge:oxidizables")
                            .unwrap()
                            .is_empty()
                    );
                });
            });
        },
    );
}
