use mod_api::__private::entity_types as vt;
use sunrise_protocol::{
    buf::Reader,
    connection::Pipe,
    entity_data::{Value, serializer},
    packets::play::Clientbound,
};
use sunrise_sim::lan::{
    entity::{Entities, FixtureRow, TrackFixture, Viewer},
    track::DataEntry,
};
use {
    crate::game::remote::tests::spawn_menu_test,
    crate::game::server_side::native_entity_refs::tests::with_client_game,
};

#[test]
#[ignore = "daily"]
fn a_client_receives_a_mannequins_main_hand() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::remote::tests::main_hand_tests::a_client_receives_a_mannequins_main_hand",
        || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (client, _server) = Pipe::pair();
                    game.connect_local(lp, client, "MannequinArmTest").unwrap();
                    spawn_menu_test(game, lp);

                    let kind = "minecraft:mannequin";
                    let network_kind = game
                        .client
                        .remote
                        .as_ref()
                        .unwrap()
                        .builtin
                        .get("minecraft:entity_type")
                        .unwrap()
                        .id(kind)
                        .unwrap();
                    let mut tracker = Default::default();
                    let mut entities = Entities::default();
                    let mut fixture = TrackFixture::new();
                    let chunks = [(0, 0)].into_iter().collect();
                    for left in [true, false] {
                        let arm = DataEntry {
                            index: 15,
                            serializer: serializer::HUMANOID_ARM,
                            value: Value::Id(i32::from(!left)),
                        };
                        let position = [0.5, 64.0, 0.5];
                        let mut row = FixtureRow::new(30, 30, vt::MANNEQUIN).at(position);
                        row.dirty_data = vec![arm.clone()];
                        row.non_default = vec![arm];
                        let present = fixture.push(row).key();

                        let mut out = Vec::new();
                        entities.tick(
                            &[present],
                            &mut fixture,
                            &mut [Viewer {
                                entity_id: 1,
                                spectator: false,
                                permission: 0,
                                sunrise: true,
                                general_entity: false,
                                attachment_sender: None,
                                moved: false,
                                position,
                                view_distance: 8,
                                chunks: &chunks,
                                sources: None,
                                far: &[],
                                tracker: &mut tracker,
                                out: &mut out,
                            }],
                            None,
                            |_, _| Some(network_kind),
                        );

                        for body in out {
                            let mut reader = Reader::new(&body);
                            let id = reader.varint().unwrap();
                            let packet = Clientbound::decode(id, reader.rest()).unwrap();
                            game.apply_packet(lp, packet).unwrap();
                        }
                        let seen = game.client.replicas.key_by_wire_i32(30).unwrap();
                        let seen =
                            sunrise_sim::mobs::mob_synced_ref(&game.client.replica_store, seen)
                                .unwrap();
                        assert_eq!(seen.main_arm_left(), left);
                    }
                })
            });
        },
    );
}
