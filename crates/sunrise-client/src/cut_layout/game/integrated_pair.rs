use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, sync_channel};
use std::time::{Duration, Instant};

use sunrise_client_gameplay::game::client_side::integrated_client::Integrated;
use sunrise_client_gameplay::game::{ClientGame, ClientTurn};
use sunrise_gameplay::game::ServerGame;
use sunrise_gameplay::game::native_guest_turn_tests::open_fixture_hub;
use sunrise_gameplay::game::server_side::ServerTurn;
use sunrise_gameplay::game::server_side::entity_io::admit_loaded_body;
use sunrise_gameplay::game::server_side::integrated::{
    ClientHandoff, Serving, run_test_owner_tasks, test_owner_request,
};
use sunrise_gameplay::game::server_side::lan::Owner;
use sunrise_gameplay_common::game::test_fixtures::fixture_resident_column;
use sunrise_protocol::crypto::offline_uuid;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    entity_store::FamilyBody,
    key::EntityKey,
};
use sunrise_sim::ticket_levels::{PLAYER_SPAWN_RADIUS, SpawnTicketKind};

use super::server_side::native_entity_refs::tests::{with_client_game, with_resident_game};

const TIMEOUT: Duration = Duration::from_secs(15);
const PLAYER: &str = "IntegratedPair";

pub(super) struct IntegratedPair<'test, 'server, 'client> {
    pub client: &'test mut ClientGame<'client>,
    server: &'test mut ServerGame<'server>,
    pub client_turn: &'test mut ClientTurn,
    pub server_turn: &'test mut ServerTurn,
}

pub(super) fn with_integrated_pair(test: impl FnOnce(&mut IntegratedPair<'_, '_, '_>)) {
    with_integrated_pair_at([0.5, 64.0, 0.5], test);
}

pub(super) fn with_integrated_pair_at(
    position: [f64; 3],
    test: impl FnOnce(&mut IntegratedPair<'_, '_, '_>),
) {
    with_client_game(|client| {
        client.with_here(|client, lp| {
            with_resident_game(|server| {
                server.with_turn(|server, lp2| {
                    for z in -PLAYER_SPAWN_RADIUS..=PLAYER_SPAWN_RADIUS {
                        for x in -PLAYER_SPAWN_RADIUS..=PLAYER_SPAWN_RADIUS {
                            let key = (x, z);
                            fixture_resident_column(&mut lp2.common.lv.world, key);
                            std::sync::Arc::make_mut(
                                lp2.common.lv.world.chunks.get_mut(&key).unwrap(),
                            )
                            .lit = true;
                        }
                    }
                    let mut saved = server.level.clone();
                    saved.position = Some(position);
                    saved.dimension = lp2.common.lv.dim().id().to_owned();
                    saved.player_extra = Some(saved.player_tag(server.res.items()));
                    lp2.lv
                        .chunk_ticking
                        .tickets
                        .add_spawn((0, 0), SpawnTicketKind::Player);
                    open_fixture_hub(server, lp2);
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
                    // The menu fixture inserts synthetic guests on connections 1 and 2.
                    host.hub.lan.shared.next_id().unwrap();
                    host.hub.lan.shared.next_id().unwrap();
                    let pipe = host.hub.lan.connect_local().unwrap();
                    client.join_world_rest().unwrap();
                    client.connect_local(lp, pipe, PLAYER).unwrap();
                    client.client.integrated = Some(integrated);

                    let mut pair = IntegratedPair {
                        client,
                        server,
                        client_turn: lp,
                        server_turn: lp2,
                    };
                    let deadline = Instant::now() + TIMEOUT;
                    while !pair
                        .client
                        .client
                        .remote
                        .as_ref()
                        .is_some_and(|remote| remote.logged_in)
                        || pair.client_turn.common.pl.player.is_none()
                    {
                        assert!(
                            Instant::now() < deadline,
                            "integrated fixture login timed out"
                        );
                        pair.tick_server(true);
                        pair.pump_client();
                        std::thread::yield_now();
                    }
                    test(&mut pair);
                });
            });
        });
    });
}

impl IntegratedPair<'_, '_, '_> {
    pub fn call<T: Send + 'static>(
        &mut self,
        f: impl FnOnce(&mut ServerGame<'_>, &mut ServerTurn) -> T + Send + 'static,
    ) -> T {
        let tasks = self.client_sender();
        run(
            self.server,
            self.server_turn,
            &mut |_, _| panic!("owner callback requires a client handoff"),
            move |server, lp, _| f(server, lp),
            tasks,
        )
    }

    pub fn call_with_client<T: Send + 'static>(
        &mut self,
        f: impl FnOnce(&mut ServerGame<'_>, &mut ServerTurn, &mut ClientHandoff<'_>) -> T
        + Send
        + 'static,
        mut observe: impl FnMut(&mut ClientGame<'_>, &mut ClientTurn),
    ) -> T {
        let tasks = self.client_sender();
        let client = &mut *self.client;
        let client_turn = &mut *self.client_turn;
        let mut handoff = |server: &mut ServerGame<'_>, _: &mut ServerTurn| {
            observe_published_packets(client, client_turn, server);
            observe(client, client_turn);
        };
        run(self.server, self.server_turn, &mut handoff, f, tasks)
    }

    fn client_sender(
        &self,
    ) -> mpsc::Sender<sunrise_gameplay_common::game::owner_link::OwnerRequest> {
        self.client
            .client
            .integrated
            .as_ref()
            .unwrap()
            .tasks
            .clone()
    }

    pub fn tick_server(&mut self, paused: bool) {
        run_test_owner_tasks(self.server, self.server_turn, &mut |_, _| {
            panic!("unexpected client handoff")
        });
        self.server.tick_server(self.server_turn, paused).unwrap();
    }

    pub fn pump_client(&mut self) {
        self.client.poll_remote(self.client_turn).unwrap();
    }
}

fn run<T: Send + 'static>(
    server: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    handoff: &mut ClientHandoff<'_>,
    f: impl FnOnce(&mut ServerGame<'_>, &mut ServerTurn, &mut ClientHandoff<'_>) -> T + Send + 'static,
    tasks: mpsc::Sender<sunrise_gameplay_common::game::owner_link::OwnerRequest>,
) -> T {
    let (answer, result) = sync_channel(1);
    let sent = tasks.send(test_owner_request(move |server, lp, handoff| {
        assert!(answer.send(f(server, lp, handoff)).is_ok());
    }));
    assert!(sent.is_ok(), "send owner test task");
    run_test_owner_tasks(server, lp, handoff);
    result.try_recv().expect("owner test task reply")
}

fn observe_published_packets(
    client: &mut ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    server: &ServerGame<'_>,
) {
    let owner = server.server.serving.as_ref().unwrap().owner;
    let host = server.server.lan.as_ref().unwrap();
    let guest = host
        .hub
        .online_players()
        .find(|guest| guest.uuid == owner)
        .unwrap();
    let published = guest.sender.test_published_packets();
    let counters = client
        .client
        .remote
        .as_ref()
        .unwrap()
        .session
        .counters
        .lock()
        .unwrap()
        .clone()
        .unwrap();
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let ready = guest
            .sender
            .test_framed_through(published)
            .is_some_and(|wire_packets| {
                counters.play_ingress_received.load(Ordering::Acquire) >= wire_packets
            });
        // Sample reader progress before dispatch so that an ingress turn cannot miss a ready packet.
        if client.test_dispatch_ready_packets(lp).unwrap() && ready {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "owner packet observation timed out"
        );
        std::thread::yield_now();
    }
}

fn admit_item(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    id: u32,
    stack: sunrise_items::items::ItemStack,
    at: sunrise_core::geometry::Vec3,
) -> EntityKey {
    let kind = mod_api::__private::entity_types::ITEM;
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        kind,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    let item = sunrise_sim::entities::ItemEntity::new(stack, at, 0.0);
    let bounds = item.bounds_at(at);
    admit_loaded_body(
        game,
        lp,
        base,
        ColdBase::new(),
        bounds,
        FamilyBody::for_kind(kind),
        &[],
        true,
        move |bodies, key| {
            bodies.items.insert(key, item);
        },
    )
    .expect("the test's item id and UUID are free")
}

fn fire_ticks(lp: &ServerTurn, key: EntityKey) -> i32 {
    lp.common.lv.store.base(key).unwrap().fire_ticks
}

fn synced_fire(lp: &ServerTurn, key: EntityKey) -> bool {
    lp.common.lv.bodies.items.get(key).unwrap().synced_fire
}

#[test]
#[ignore = "daily"]
fn inventory_boxes_follow_menu_indices_and_the_input_layout() {
    use sunrise_client_gameplay::game::client_side::native_menu_refs::tests::{
        check_inventory_boxes_follow_menu_indices_and_the_input_layout, with_panel,
    };
    with_panel(
        0,
        check_inventory_boxes_follow_menu_indices_and_the_input_layout,
    );
}

/// Issue #6827: Sunrise's server dropped-item tracker captures `DATA_SHARED_FLAGS_ID` bit 0
/// at the `Entity.baseTick` boundary (`remainingFireTicks > 0 || hasVisualFire`, without
/// gating by `ItemEntity.fireImmune` on the wire) and clears it when fire goes out, driving
/// client block light, flames, and Mod API `entity_is_on_fire` end-to-end.
#[test]
#[ignore = "daily"]
fn joined_server_and_client_sync_dropped_item_fire_ignition_and_extinguish() {
    if sunrise_gameplay_common::game::test_fixtures::run_fresh_cases(
        concat!(
            module_path!(),
            "::joined_server_and_client_sync_dropped_item_fire_ignition_and_extinguish"
        )
        .split_once("::")
        .unwrap()
        .1,
        "SUNRISE_DROPPED_ITEM_FIRE_SYNC_CHILD",
        &["fire-sync"],
    ) {
        return;
    }
    use sunrise_core::{geometry::Vec3, nbt::Tag};
    use sunrise_gameplay::game::native_guest_turn_tests::with_guests_at;
    use sunrise_gameplay::game::server_side::ServerAt;
    use sunrise_gameplay_common::game::{
        GameGameExt1 as _, execution_role::ExecutionRole,
        native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _,
        native_entity_state_common::NativeEntityStateCommonGameExt1 as _,
    };
    use sunrise_items::items::ItemStack;
    use sunrise_level::chunk::Chunk;
    use sunrise_protocol::{
        buf::Reader,
        entity_data::{Value, serializer},
        packets::play::Clientbound,
    };
    use sunrise_sim::lan::entity::{Entities, Tracker, Viewer};

    let root = crate::prepared_test_root::prepared_root(&[
        sunrise_core::prepared_test_support::STREAMING_INPUTS,
        sunrise_core::prepared_test_support::SERVER_INPUTS,
        &["entity-models.json", "gameplay-facts.json"],
    ]);
    with_guests_at(root.clone(), |server| {
        server.with_turn(|server, lp| {
        sunrise_client_gameplay::game::native_entity_refs::tests::with_game_role_client(
            root,
            ExecutionRole::Client,
            |client| { client.with_here(|client, lp2| {
                let _pipe =
                    sunrise_client_gameplay::game::client_side::native_client_session::tests::logged_client(
                        client, lp2,
                    );
                for chunk in [
                    &mut lp.common.lv.world.chunks,
                    &mut lp2.common.lv.world.chunks,
                ] {
                    chunk.insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
                }
                let registry = server.common.pack.assets.registry;
                let stone = registry.default_state("minecraft:stone").unwrap();
                let fire = registry.default_state("minecraft:fire").unwrap();
                let air = registry.default_state("minecraft:air").unwrap();
                lp.common.lv.world.set(4, 63, 4, stone).unwrap();
                lp.common.lv.world.set(5, 63, 4, stone).unwrap();

                let camera = glam::DVec3::new(4.5, 65.0, 7.5);
                let ambient_block = u32::from(lp2.common.lv.world.light(4, 64, 4) & 15) * 16;
                assert_ne!(ambient_block, 15 * 16);

                let stick_id = 601_u32;
                let sword_id = 602_u32;
                let stick_key = admit_item(
                    server,
                    lp,
                    stick_id,
                    ItemStack::new("minecraft:stick", 1),
                    Vec3::new(4.5, 64.0, 4.5),
                );
                admit_item(
                    server,
                    lp,
                    sword_id,
                    ItemStack::new("minecraft:netherite_sword", 1),
                    Vec3::new(5.5, 64.0, 4.5),
                );
                server.server.ticked_entities_through = sword_id;
                server.update_chunk_tickets(lp);
                assert!(server.entity_ticking_area(lp)(4, 4));

                let mut level = Entities::default();
                let mut tracker = Tracker::default();
                let chunks = [(0, 0)].into_iter().collect();
                let sync_once = |server: &mut ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                                 client: &mut ClientGame<'_>,
                                 lp2: &mut sunrise_client_gameplay::game::ClientTurn,
                                 level: &mut Entities,
                                 tracker: &mut Tracker|
                 -> Vec<Clientbound> {
                    let mut raw = Vec::new();
                    let sync = server.server.lan.as_ref().unwrap().hub.sync().clone();
                    let mut viewers = [Viewer {
                        entity_id: 12,
                        spectator: false,
                        permission: 0,
                        sunrise: false,
                        general_entity: false,
                        moved: false,
                        position: [4.5, 64.0, 4.5],
                        view_distance: 2,
                        chunks: &chunks,
                        sources: None,
                        far: &[],
                        attachment_sender: None,
                        tracker,
                        out: &mut raw,
                    }];
                    server
                        .with_lan_live(lp, |live, keys| {
                            level.tick(keys, live, &mut viewers, None, |kind, custom| {
                                let name = custom.or_else(|| {
                                    sunrise_sim::store::classes_generated::kind_spec(kind)
                                        .map(|s| s.id)
                                })?;
                                sync.id("minecraft:entity_type", name)
                            });
                        })
                        .unwrap();
                    let mut packets = Vec::with_capacity(raw.len());
                    for body in raw {
                        let mut reader = Reader::new(&body);
                        let pkt =
                            Clientbound::decode(reader.varint().unwrap(), reader.rest()).unwrap();
                        client.handle_packet(lp2, pkt.clone()).unwrap();
                        packets.push(pkt);
                    }
                    packets
                };
                let shared_flags = |packets: &[Clientbound], id: u32| -> Option<i8> {
                    packets.iter().find_map(|p| match p {
                        Clientbound::SetEntityData(d) if d.id == id as i32 => d
                            .values
                            .iter()
                            .find_map(|(idx, ser, val)| match (idx, ser, val) {
                                (0, &serializer::BYTE, Value::Byte(flags)) => Some(*flags),
                                _ => None,
                            }),
                        _ => None,
                    })
                };

                let epoch = client.common.native_lifecycle.epoch().unwrap();
                let stick_ref = mod_api::EntityRef::new(
                    epoch,
                    mod_api::EntityId::new(stick_id).unwrap(),
                    mod_api::Incarnation::ENTITY,
                );
                let sword_ref = mod_api::EntityRef::new(
                    epoch,
                    mod_api::EntityId::new(sword_id).unwrap(),
                    mod_api::Incarnation::ENTITY,
                );

                // 1. Cold baseline: neither stick nor netherite sword sends bit 0 or burns.
                let paired = sync_once(server, lp, client, lp2, &mut level, &mut tracker);
                assert_eq!(shared_flags(&paired, stick_id), None);
                assert_eq!(shared_flags(&paired, sword_id), None);
                assert_eq!(lp2.common.lv.bodies.items.iter().len(), 2);
                let replica_key = |client: &ClientGame<'_>, id: u32| {
                    client.client.replicas.key_by_wire_i32(id as i32).unwrap()
                };
                let (stick_replica, sword_replica) = (
                    replica_key(client, stick_id),
                    replica_key(client, sword_id),
                );
                assert_eq!(client.entity_is_on_fire(lp2, stick_ref), Some(false));
                assert_eq!(client.entity_is_on_fire(lp2, sword_ref), Some(false));
                let mut additive = Vec::new();
                let (cold_scene, _, _, _) =
                    client.entity_geometry(lp2, camera, 0.0, None, Vec::new(), &mut additive);

                // `fire_render::flames` for a 0.25 x 0.25 dropped item emits 2 quads (8 vertices).
                const ITEM_FLAME_VERTICES: usize = 8;

                // 2. Post-movement fire contact on tick 1 ignites the stick after `baseTick`, so
                //    wire bit 0 does not arrive early; tick 2's `baseTick` transmits exact `0x01`.
                lp.common.lv.world.set(4, 64, 4, fire).unwrap();
                server.tick_entities_walk(lp, true).unwrap();
                assert!(fire_ticks(lp, stick_key) > 0);
                assert!(!synced_fire(lp, stick_key));
                let contact_tick = sync_once(server, lp, client, lp2, &mut level, &mut tracker);
                assert_eq!(shared_flags(&contact_tick, stick_id), None);
                assert_eq!(client.entity_is_on_fire(lp2, stick_ref), Some(false));

                server.tick_entities_walk(lp, true).unwrap();
                assert!(synced_fire(lp, stick_key));
                let ignited = sync_once(server, lp, client, lp2, &mut level, &mut tracker);
                assert_eq!(shared_flags(&ignited, stick_id), Some(0x01));
                assert_eq!(client.entity_is_on_fire(lp2, stick_ref), Some(true));
                assert_eq!(client.entity_is_on_fire(lp2, sword_ref), Some(false));
                let mut stick_verts = Vec::new();
                client.dropped_item_geometry(lp2, camera, 0.0, &mut stick_verts, &[stick_replica]);
                assert!(!stick_verts.is_empty());
                assert!(
                    stick_verts
                        .iter()
                        .all(|v| ((v.light >> 8) & 0xFF) == 15 * 16)
                );
                additive.clear();
                let (burning_scene, _, _, _) =
                    client.entity_geometry(lp2, camera, 0.0, None, Vec::new(), &mut additive);
                assert_eq!(burning_scene.len(), cold_scene.len() + ITEM_FLAME_VERTICES);

                // 3. Extinguish stick on server: next `baseTick` clears bit 0 (`0x00`);
                //    block light and flames go out.
                lp.common.lv.world.set(4, 64, 4, air).unwrap();
                assert!(
                    server
                        .entity(lp, stick_id)
                        .unwrap()
                        .set_remaining_fire_ticks(&mut ServerAt { g: server, lp }, 0)
                );
                server.tick_entities_walk(lp, true).unwrap();
                let extinguished = sync_once(server, lp, client, lp2, &mut level, &mut tracker);
                assert_eq!(shared_flags(&extinguished, stick_id), Some(0x00));
                assert_eq!(client.entity_is_on_fire(lp2, stick_ref), Some(false));
                stick_verts.clear();
                client.dropped_item_geometry(lp2, camera, 0.0, &mut stick_verts, &[stick_replica]);
                assert!(!stick_verts.is_empty());
                assert!(
                    stick_verts
                        .iter()
                        .all(|v| ((v.light >> 8) & 0xFF) == ambient_block)
                );
                additive.clear();
                let (extinguished_scene, _, _, _) =
                    client.entity_geometry(lp2, camera, 0.0, None, Vec::new(), &mut additive);
                assert_eq!(extinguished_scene.len(), cold_scene.len());

                // 3b. Vanilla `TagValueInput.getBooleanOr` narrows numeric tags to a byte, so
                //     `{HasVisualFire:256s}` reads false and does not light the cold stick.
                server.replace_persist_raw(
                    lp,
                    stick_id,
                    Some(Tag::compound([("HasVisualFire", Tag::Short(256))])),
                );
                server.tick_entities_walk(lp, true).unwrap();
                assert!(!synced_fire(lp, stick_key));
                let narrow_zero = sync_once(server, lp, client, lp2, &mut level, &mut tracker);
                assert_eq!(shared_flags(&narrow_zero, stick_id), None);
                assert_eq!(client.entity_is_on_fire(lp2, stick_ref), Some(false));

                // 4. Glowing fire-immune netherite sword with `HasVisualFire:1b` transmits raw
                //    `0x41` on the wire (`FLAG_ONFIRE | FLAG_GLOWING`), while the client applies
                //    `ItemEntity.fireImmune` and renders no burning block light or flames.
                //    First verify `Glowing:256s` narrows to byte 0 and sends only `0x01`.
                server.replace_persist_raw(
                    lp,
                    sword_id,
                    Some(Tag::compound([
                        ("Glowing", Tag::Short(256)),
                        ("HasVisualFire", Tag::Byte(1)),
                    ])),
                );
                server.tick_entities_walk(lp, true).unwrap();
                let narrow_glowing = sync_once(server, lp, client, lp2, &mut level, &mut tracker);
                assert_eq!(shared_flags(&narrow_glowing, sword_id), Some(0x01));
                assert!(
                    !client
                        .client
                        .remote
                        .as_ref()
                        .unwrap()
                        .glowing
                        .contains(&(sword_id as i32))
                );
                assert_eq!(client.entity_is_on_fire(lp2, sword_ref), Some(false));

                server.replace_persist_raw(
                    lp,
                    sword_id,
                    Some(Tag::compound([
                        ("Glowing", Tag::Byte(1)),
                        ("HasVisualFire", Tag::Byte(1)),
                    ])),
                );
                server.tick_entities_walk(lp, true).unwrap();
                let visual_fire = sync_once(server, lp, client, lp2, &mut level, &mut tracker);
                assert_eq!(shared_flags(&visual_fire, sword_id), Some(0x41));
                assert!(
                    client
                        .client
                        .remote
                        .as_ref()
                        .unwrap()
                        .glowing
                        .contains(&(sword_id as i32))
                );
                assert_eq!(client.entity_is_on_fire(lp2, sword_ref), Some(false));
                let mut sword_verts = Vec::new();
                client.dropped_item_geometry(lp2, camera, 0.0, &mut sword_verts, &[sword_replica]);
                assert!(!sword_verts.is_empty());
                assert!(
                    sword_verts
                        .iter()
                        .all(|v| ((v.light >> 8) & 0xFF) == ambient_block)
                );
                additive.clear();
                let (visual_fire_scene, _, _, _) =
                    client.entity_geometry(lp2, camera, 0.0, None, Vec::new(), &mut additive);
                assert_eq!(visual_fire_scene.len(), cold_scene.len());
            });},
        );
    });
    });
}
