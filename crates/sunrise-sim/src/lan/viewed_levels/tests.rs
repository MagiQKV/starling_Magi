//! The hub's side of viewed levels: what a viewing client is sent, the linger, the refusals, and
//! that an area is never one of a level's players.
use super::areas::{ChunkArea, ChunkAreaMode, ChunkAreaRefusal, ChunkCap, ViewedCaps};
use super::view::LINGER;
use crate::lan::{
    Out, PlayerBodies, PlayerRecords, TestSlab,
    data::SyncData,
    entity::TrackPhase,
    guest::Guest,
    hub::{Hub, HubConfig, TickCtx, levels::HubLevelId},
};
use crate::world::World;
use std::sync::mpsc::Receiver;
use sunrise_core::vanilla_bytes::Writer;
use sunrise_protocol::{
    buf::Reader,
    ids::play::clientbound as ids,
    packets::play::Clientbound as C,
    viewed_levels::{self, Answer, CHANNEL, Level, Message, ScopedPacket},
};

/// A hub with the slab its guests' records live in.
struct Rig {
    hub: Hub,
    slab: TestSlab,
}

impl std::ops::Deref for Rig {
    type Target = Hub;
    fn deref(&self) -> &Hub {
        &self.hub
    }
}

impl std::ops::DerefMut for Rig {
    fn deref_mut(&mut self) -> &mut Hub {
        &mut self.hub
    }
}

impl Rig {
    /// The hub's row for level `key`, made on first sight.
    fn level(&mut self, key: &str) -> HubLevelId {
        self.hub
            .register_level(sunrise_core::level_key::LevelKey::parse(key).unwrap())
    }

    fn set_position(&mut self, index: usize, at: [f64; 3]) {
        let key = self.hub.guests[index].player;
        self.slab.body_parts(key).unwrap().body.set_position(at);
    }
}

const NETHER: &str = "minecraft:the_nether";
/// The Nether's index in the Login packet's levels (overworld, the_end, the_nether).
const NETHER_INDEX: i32 = 2;

/// A hub with the players `uuids`, each placed in the Overworld at (0.5, 64, 0.5) with a client
/// that views up to `max_levels` other levels and a batch quota of 9; each one's packets. The
/// client is of revision 3, which names a viewed level by its Login index ([`got`] reads that
/// form); [`hub_bound`] has clients of revision 4.
fn hub_with(uuids: &[u128], max_levels: u8) -> (Rig, Vec<Receiver<Out>>) {
    hub_answered(
        uuids,
        Answer {
            revision: viewed_levels::REVISION_3,
            max_levels,
        },
    )
}

/// [`hub_with`], each client of revision 4, viewing 2 levels: slots and epochs ([`got_bound`]).
fn hub_bound(uuids: &[u128]) -> (Rig, Vec<Receiver<Out>>) {
    hub_answered(
        uuids,
        Answer {
            revision: viewed_levels::REVISION_4,
            max_levels: 2,
        },
    )
}

/// [`hub_with`], each client having given `answer`.
fn hub_answered(uuids: &[u128], answer: Answer) -> (Rig, Vec<Receiver<Out>>) {
    let config = crate::lan::NetConfig {
        announce: false,
        ..crate::lan::NetConfig::loopback(0, "ViewedLevelsTest".into(), 4)
    };
    // Players are an entity type its clients know, so the levels' players are tracked.
    let mut sync = SyncData::empty();
    sync.builtin.registries.insert(
        "minecraft:entity_type".into(),
        sunrise_protocol::registry::Ids::from_names(vec!["minecraft:player".into()]),
    );
    sync.add_vanilla_dimension_types();
    sync.dynamic.registries.insert(
        "minecraft:world_clock".into(),
        vec![(
            "minecraft:overworld".into(),
            Some(sunrise_core::nbt::Tag::End),
        )],
    );
    let sync = std::sync::Arc::new(sync);
    let lan = crate::lan::Lan::start_with(sync.clone(), config).unwrap();
    let encoder = crate::lan::chunks::ChunkEncoder::new(
        [] as [(std::sync::Arc<str>, bool); 0],
        &sunrise_protocol::registry::Builtin::default(),
        &[],
        &[],
        Default::default(),
    );
    let hub_config = HubConfig {
        default_game_mode: 0,
        guest_commands: false,
        force_game_mode: false,
        hardcore: false,
        view_distance: 10,
        simulation_distance: 10,
        allow_flight: false,
        seed: 0,
        max_players: 20,
        integrated: false,
        levels: Default::default(),
        level_seeds: Default::default(),
    };
    let mut hub = Hub::new(
        lan,
        sync,
        encoder,
        hub_config,
        crate::test_resources::loop_context(sunrise_world::native_load_context::LoopSide::Server),
    );
    hub.ticks = 10;
    hub.register_level(sunrise_core::level_key::LevelKey::OVERWORLD);
    let clock_layout = sunrise_world::clock_layout::ClockLayout::builtin();
    let clock_key = crate::lan::hub::clock_sync::ClockSyncKey {
        hub: hub.identity(),
        world: 1,
        layout: clock_layout.id(),
        clocks: 1,
        advance_time: true,
        wire: hub.sync_generation(),
    };
    hub.publish_clocks(clock_key, &clock_layout, |_| (0, 0.0, 1.0))
        .unwrap();
    let mut slab = TestSlab::default();
    let levels = hub.level_keys();
    let mut receivers = Vec::new();
    for &uuid in uuids {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut sender = crate::lan::PlayerSender::new(tx, std::sync::Arc::default());
        sender.viewed_levels = answer;
        let mut g = Guest::new(
            slab.alloc_at([0.5, 64.0, 0.5]),
            crate::lan::Joined {
                conn: uuid as u32,
                uuid,
                name: format!("P{uuid}"),
                properties: Vec::new(),
                info: sunrise_protocol::packets::configuration::ClientInformation::new(8),
                brand: "sunrise".into(),
                sender,
                latency: std::sync::Arc::new(std::sync::atomic::AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            uuid as i32,
            [0.5, 64.0, 0.5],
            8,
        );
        g.placed = true;
        g.dimension = "minecraft:overworld".into();
        g.batch_quota = 9.0;
        g.max_unacknowledged = 10;
        g.viewed.logged_in_with(levels.clone());
        hub.guests.push(g, &mut slab);
        receivers.push(rx);
    }
    (Rig { hub, slab }, receivers)
}

fn area(level: &str, center: (i32, i32), radius: u32, mode: ChunkAreaMode) -> ChunkArea {
    ChunkArea {
        level: level.into(),
        center,
        radius,
        mode,
    }
}

fn nether(radius: u32) -> Vec<ChunkArea> {
    vec![area(NETHER, (0, 0), radius, ChunkAreaMode::Loaded)]
}

/// A Nether with lit columns out to `r` around (0, 0).
fn lit_columns(r: i32) -> World {
    let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
    for z in -r..=r {
        for x in -r..=r {
            let mut chunk = crate::chunk::Chunk::empty(x, z);
            chunk.lit = true;
            world.chunks.insert((x, z), std::sync::Arc::new(chunk));
        }
    }
    world
}

/// `f` with a tick context for `level` over `world`.
fn in_ctx<R>(level: HubLevelId, world: &mut World, f: impl FnOnce(&mut TickCtx) -> R) -> R {
    let mut next_entity = 100;
    let border = crate::worldborder::WorldBorder::default();
    let mut ctx = TickCtx {
        level,
        game_time: 0,
        sea_level: 63,
        world,
        next_entity: &mut next_entity,
        spawn: [0.5, 64.0, 0.5],
        spawn_angle: [0.0; 2],
        spawn_dimension: "minecraft:overworld",
        difficulty: 2,
        difficulty_locked: false,
        clock_rate: 1.0,
        tick_rate: 20.0,
        tick_frozen: false,
        tick_steps: Default::default(),
        collision: None,
        border: &border,
        streaming: None,
        ticking: None,
    };
    f(&mut ctx)
}

/// One pass of `level`.
fn run_level(hub: &mut Rig, level: HubLevelId, world: &mut World) {
    in_ctx(level, world, |ctx| {
        let _ = hub
            .hub
            .tick_level(ctx, TrackPhase::Scheduled, None, &mut hub.slab);
    });
}

/// A packet a client was sent: a plain one, or what `sunrise:levels` carried.
#[derive(Debug, PartialEq)]
enum Got {
    Plain(i32),
    Open(i32),
    Wrapped { level: i32, id: i32, body: Vec<u8> },
    Close(i32),
}

fn got(rx: &Receiver<Out>) -> Vec<Got> {
    let mut out = Vec::new();
    let bodies = rx.try_iter().flat_map(|o| match o {
        Out::Packet(body) => vec![body],
        Out::Packets(bodies) => bodies,
        Out::Disconnect(_) => Vec::new(),
    });
    for body in bodies {
        let mut r = Reader::new(&body);
        let id = r.varint().unwrap();
        let payload = match C::decode(id, r.rest()) {
            Ok(C::CustomPayload(p)) if p.channel == CHANNEL => p,
            _ => {
                out.push(Got::Plain(id));
                continue;
            }
        };
        match Message::decode_in(&payload.data, viewed_levels::REVISION_3).unwrap() {
            Message::Open { level, .. } => out.push(Got::Open(level.number())),
            Message::Close { level } => out.push(Got::Close(level.number())),
            Message::Run { level, packets } => out.extend(packets.into_iter().map(|packet| {
                let ScopedPacket::Play(id, body) = packet else {
                    panic!("expected a vanilla packet");
                };
                Got::Wrapped {
                    level: level.number(),
                    id,
                    body: body.to_vec(),
                }
            })),
            Message::Swap { .. } => unreachable!("no swap below revision 4"),
            Message::Far { .. } => unreachable!("no far below revision 5"),
        }
    }
    out
}

/// The columns of the wrapped packets of kind `id` (chunks and forgets), in order.
fn wrapped_columns(got: &[Got], kind: i32) -> Vec<(i32, i32)> {
    got.iter()
        .filter_map(|g| match g {
            Got::Wrapped { level, id, body } if *id == kind => {
                assert_eq!(*level, NETHER_INDEX);
                match C::decode(*id, body).unwrap() {
                    C::LevelChunkWithLight(p) => Some((p.x, p.z)),
                    C::ForgetLevelChunk(p) => Some((p.pos[0], p.pos[1])),
                    other => panic!("{other:?}"),
                }
            }
            _ => None,
        })
        .collect()
}

/// A player in the Overworld whose client views 2 levels, with a Nether area: the Nether is
/// opened with its clock, then its nearest 9 chunks go wrapped in a plain batch; a block change
/// in a sent column follows them wrapped.
#[test]
#[ignore = "daily"]
fn a_nether_area_is_sent_wrapped_in_a_plain_batch() {
    let (mut hub, rx) = hub_with(&[1], 2);
    hub.set_viewed_areas(1, "test:portal", nether(2)).unwrap();
    let level = hub.level(NETHER);
    let mut world = lit_columns(3);
    run_level(&mut hub, level, &mut world);
    let sent = got(&rx[0]);
    assert_eq!(sent[0], Got::Open(NETHER_INDEX), "{sent:?}");
    assert!(
        matches!(sent[1], Got::Wrapped { level: NETHER_INDEX, id, .. } if id == ids::SET_TIME),
        "{sent:?}"
    );
    assert_eq!(sent[2], Got::Plain(ids::CHUNK_BATCH_START));
    assert_eq!(sent.last(), Some(&Got::Plain(ids::CHUNK_BATCH_FINISHED)));
    let columns = wrapped_columns(&sent, ids::LEVEL_CHUNK_WITH_LIGHT);
    assert_eq!(columns.len(), 9, "the batch quota");
    assert_eq!(columns[0], (0, 0));
    assert!(columns.iter().all(|&(x, z)| x.abs() <= 1 && z.abs() <= 1));
    assert!(!sent.contains(&Got::Plain(ids::LEVEL_CHUNK_WITH_LIGHT)));
    let g = &hub.guests[0];
    assert!(g.sent_chunks.is_empty(), "its own level's chunks are apart");
    assert_eq!(g.unacknowledged, 1);
    // A change in a sent column reaches it wrapped; one in a column not sent does not.
    world.open_block_log();
    world.log_block_change((3, 64, 3));
    world.log_block_change((40, 64, 40));
    hub.guests.update(0, |g| g.batch_quota = 0.0);
    run_level(&mut hub, level, &mut world);
    let updates: Vec<_> = got(&rx[0])
        .into_iter()
        .filter_map(|g| match g {
            Got::Wrapped { level, id, body } if id == ids::BLOCK_UPDATE => {
                let Ok(C::BlockUpdate(p)) = C::decode(id, &body) else {
                    panic!("not a block update");
                };
                Some((level, p.pos))
            }
            Got::Plain(id) => panic!("plain packet {id}"),
            _ => None,
        })
        .collect();
    assert_eq!(updates, vec![(NETHER_INDEX, [3, 64, 3])]);
}

/// A vanilla client (no capability answer, so 0 levels) gets no area in another level and
/// nothing of it; an area in its own level holds its ticket and sends nothing past its view.
#[test]
#[ignore = "daily"]
fn a_vanilla_client_gets_nothing() {
    let (mut hub, rx) = hub_with(&[1], 0);
    assert_eq!(
        hub.set_viewed_areas(1, "test:portal", nether(1)),
        Err(ChunkAreaRefusal::TooManyLevels { asked: 1, cap: 0 })
    );
    let own = vec![area(
        "minecraft:overworld",
        (40, 40),
        1,
        ChunkAreaMode::Loaded,
    )];
    hub.set_viewed_areas(1, "test:portal", own).unwrap();
    assert_eq!(hub.viewed_tickets("minecraft:overworld").len(), 1);
    let level = hub.level(NETHER);
    let mut world = lit_columns(2);
    run_level(&mut hub, level, &mut world);
    let level = hub.level("minecraft:overworld");
    run_level(&mut hub, level, &mut world);
    let sent = got(&rx[0]);
    assert!(
        sent.iter().all(|g| matches!(g, Got::Plain(_))),
        "nothing on sunrise:levels: {sent:?}"
    );
}

/// A withdrawn area's chunks stay on the client 52 ticks, then are forgotten, then the level is
/// closed; nothing more follows.
#[test]
#[ignore = "daily"]
fn a_withdrawn_areas_chunks_are_forgotten_after_the_linger_then_closed() {
    assert_eq!(LINGER, 52);
    let (mut hub, rx) = hub_with(&[1], 2);
    hub.set_viewed_areas(1, "test:portal", nether(1)).unwrap();
    let level = hub.level(NETHER);
    let mut world = lit_columns(2);
    run_level(&mut hub, level, &mut world);
    assert_eq!(
        wrapped_columns(&got(&rx[0]), ids::LEVEL_CHUNK_WITH_LIGHT).len(),
        9
    );
    hub.set_viewed_areas(1, "test:portal", Vec::new()).unwrap();
    hub.ticks = 11;
    run_level(&mut hub, level, &mut world);
    hub.ticks = 11 + 51;
    run_level(&mut hub, level, &mut world);
    assert!(
        wrapped_columns(&got(&rx[0]), ids::FORGET_LEVEL_CHUNK).is_empty(),
        "not before 52 ticks"
    );
    hub.ticks = 11 + 52;
    run_level(&mut hub, level, &mut world);
    let last = got(&rx[0]);
    let mut forgotten = wrapped_columns(&last, ids::FORGET_LEVEL_CHUNK);
    forgotten.sort_unstable();
    let expected: Vec<_> = (-1..=1)
        .flat_map(|x| (-1..=1).map(move |z| (x, z)))
        .collect();
    assert_eq!(forgotten, expected);
    assert_eq!(last.last(), Some(&Got::Close(NETHER_INDEX)));
    assert!(hub.guests[0].viewed.view(NETHER).is_none());
    assert!(!hub.viewed.active(), "no area nor view left on the server");
    hub.ticks += 1;
    run_level(&mut hub, level, &mut world);
    assert_eq!(got(&rx[0]), Vec::new());
}

/// Each limit refuses with its cap's name and value, and the areas asked before stay.
#[test]
#[ignore = "daily"]
fn each_limit_refuses_with_its_cap_and_keeps_the_old_areas() {
    use ChunkAreaMode::{Loaded, Ticking};
    let (mut hub, _rx) = hub_with(&[1, 2], 2);
    let refused = |hub: &mut Hub, uuid, areas| hub.set_viewed_areas(uuid, "test:portal", areas);
    hub.set_viewed_areas(1, "test:portal", nether(4)).unwrap();
    assert_eq!(
        refused(&mut hub, 9, nether(1)),
        Err(ChunkAreaRefusal::NotOnline)
    );
    assert_eq!(
        refused(&mut hub, 1, nether(33)),
        Err(ChunkAreaRefusal::RadiusTooLarge {
            radius: 33,
            max: 32
        })
    );
    let many: Vec<_> = (0..33)
        .map(|i| area(NETHER, (i * 3, 0), 0, Loaded))
        .collect();
    assert_eq!(
        refused(&mut hub, 1, many),
        Err(ChunkAreaRefusal::TooManyAreas { asked: 33, max: 32 })
    );
    let three = vec![
        area(NETHER, (0, 0), 0, Loaded),
        area("minecraft:the_end", (0, 0), 0, Loaded),
        area("test:third", (0, 0), 0, Loaded),
    ];
    assert_eq!(
        refused(&mut hub, 1, three),
        Err(ChunkAreaRefusal::TooManyLevels { asked: 3, cap: 2 })
    );
    let chunks = |cap, asked, limit| {
        Err(ChunkAreaRefusal::TooManyChunks {
            cap,
            level: NETHER.into(),
            asked,
            limit,
        })
    };
    // Radius 21 holds (2r + 3)² = 2025 chunks; a ticking chunk far away adds the 24 of its rings.
    hub.set_viewed_areas(2, "test:portal", vec![area(NETHER, (0, 0), 21, Loaded)])
        .unwrap();
    assert_eq!(
        refused(
            &mut hub,
            1,
            vec![
                area(NETHER, (0, 0), 21, Loaded),
                area(NETHER, (100, 0), 0, Ticking)
            ]
        ),
        chunks(ChunkCap::LoadedPerPlayer, 2049, 2048)
    );
    assert_eq!(
        refused(&mut hub, 1, vec![area(NETHER, (0, 0), 11, Ticking)]),
        chunks(ChunkCap::TickingPerPlayer, 529, 441)
    );
    hub.viewed.caps = ViewedCaps {
        loaded_per_level: 4000,
        ticking_per_level: 800,
        ..ViewedCaps::default()
    };
    assert_eq!(
        refused(&mut hub, 1, vec![area(NETHER, (0, 0), 21, Loaded)]),
        chunks(ChunkCap::LoadedPerLevel, 2025 + 2025, 4000)
    );
    hub.set_viewed_areas(2, "test:portal", vec![area(NETHER, (0, 0), 10, Ticking)])
        .unwrap();
    assert_eq!(
        refused(&mut hub, 1, vec![area(NETHER, (0, 0), 10, Ticking)]),
        chunks(ChunkCap::TickingPerLevel, 441 + 441, 800)
    );
    assert_eq!(hub.viewed_areas(1, "test:portal"), nether(4));
}

/// A player in the Nether with an Overworld area is not one of the Overworld's players: it is
/// not here, not watching, holds no player ticket and is not counted where the level's players
/// are; its area is its own ticket.
#[test]
#[ignore = "daily"]
fn an_area_is_not_a_player() {
    let (mut hub, _rx) = hub_with(&[1], 2);
    let level = hub.level("minecraft:overworld");
    hub.level(NETHER);
    hub.guests.update(0, |g| g.dimension = NETHER.into());
    let overworld = vec![area(
        "minecraft:overworld",
        (40, 40),
        2,
        ChunkAreaMode::Ticking,
    )];
    hub.set_viewed_areas(1, "test:portal", overworld).unwrap();
    let g = &hub.guests[0];
    assert!(g.views_level("minecraft:overworld"));
    assert!(!hub.here(level, g) && !hub.watches(level, g) && !g.placed_in("minecraft:overworld"));
    assert_eq!(
        hub.hub.loading_chunks(level, |_| true, &hub.slab).count(),
        0
    );
    assert_eq!(
        hub.viewed_tickets("minecraft:overworld"),
        vec![crate::ticket_levels::ViewedTicket {
            center: (40, 40),
            radius: 2,
            ticking: true
        }]
    );
    assert_eq!(hub.viewed_level("minecraft:overworld"), Some(true));
}

/// A player that disconnects takes its areas, their tickets and their squares with it.
#[test]
#[ignore = "daily"]
fn disconnect_drops_the_areas_and_their_tickets() {
    let (mut hub, _rx) = hub_with(&[1], 2);
    hub.set_viewed_areas(1, "test:portal", nether(3)).unwrap();
    assert_eq!(hub.viewed_extra(NETHER), vec![((0, 0), 3)]);
    hub.hub.remove_guest(0, "left", &mut hub.slab);
    assert!(!hub.viewed.active());
    assert!(hub.viewed_tickets(NETHER).is_empty() && hub.viewed_extra(NETHER).is_empty());
    assert_eq!(hub.viewed_level(NETHER), None);
}

/// A client keeps at most 2048 columns of a viewed level in this protocol revision: once its
/// view holds that many, nothing more of the level is sent, though the areas may cover more.
#[test]
#[ignore = "daily"]
fn a_view_holding_2048_columns_is_sent_no_more() {
    let (mut hub, rx) = hub_with(&[1], 2);
    hub.set_viewed_areas(1, "test:portal", nether(2)).unwrap();
    let level = hub.level(NETHER);
    let mut world = lit_columns(3);
    run_level(&mut hub, level, &mut world);
    assert_eq!(
        wrapped_columns(&got(&rx[0]), ids::LEVEL_CHUNK_WITH_LIGHT).len(),
        9
    );
    hub.guests.update(0, |g| {
        let view = g.viewed.views.get_mut(NETHER).unwrap();
        view.sent.extend((0..2048 - 9).map(|i| (1000 + i, 1000)));
        g.batch_quota = 9.0;
        g.unacknowledged = 0;
    });
    hub.ticks += 1;
    run_level(&mut hub, level, &mut world);
    let sent = got(&rx[0]);
    assert!(
        wrapped_columns(&sent, ids::LEVEL_CHUNK_WITH_LIGHT).is_empty(),
        "{sent:?}"
    );
    assert_eq!(hub.guests[0].viewed.view(NETHER).unwrap().queue.len(), 16);
}

/// A centre past the world border's 1,875,000 chunks on either axis is refused with that limit,
/// whatever the radius, and changes nothing; centres on the limit hold their squares and
/// tickets there.
#[test]
#[ignore = "daily"]
fn a_centre_past_the_world_border_is_refused() {
    use ChunkAreaMode::{Loaded, Ticking};
    let (mut hub, _rx) = hub_with(&[1], 2);
    hub.set_viewed_areas(1, "test:portal", nether(1)).unwrap();
    for center in [
        (i32::MAX, 0),
        (0, i32::MIN),
        (i32::MIN, i32::MAX),
        (1_875_001, 0),
        (0, -1_875_001),
    ] {
        assert_eq!(
            hub.set_viewed_areas(1, "test:portal", vec![area(NETHER, center, 0, Loaded)]),
            Err(ChunkAreaRefusal::CenterOutOfRange {
                center,
                max: 1_875_000
            }),
            "{center:?}"
        );
    }
    assert_eq!(hub.viewed_areas(1, "test:portal"), nether(1));
    let edge = vec![
        area(NETHER, (1_875_000, -1_875_000), 19, Loaded),
        area(NETHER, (-1_875_000, 1_875_000), 10, Ticking),
    ];
    hub.set_viewed_areas(1, "test:portal", edge.clone())
        .unwrap();
    assert_eq!(
        hub.viewed_extra(NETHER),
        vec![((1_875_000, -1_875_000), 19), ((-1_875_000, 1_875_000), 11)]
    );
    let mut tickets = crate::ticket_levels::ChunkTickets::default();
    tickets.update(Some(crate::ticket_levels::Sources {
        viewed: hub.viewed_tickets(NETHER),
        ..Default::default()
    }));
    let levels = tickets.levels();
    assert!(levels.entity_ticking(-1_874_990, 1_875_010));
    assert!(!levels.entity_ticking(-1_874_989, 1_875_000));
    assert!(
        !levels.block_ticking(1_875_000, -1_875_000),
        "Loaded ticks nothing"
    );
}

/// A column still waiting for its postprocessing (vanilla runs `postProcessGeneration` before
/// a chunk is sent) is held back until it is done; the others go meanwhile.
#[test]
#[ignore = "daily"]
fn a_column_waiting_for_its_postprocessing_is_not_sent() {
    let (mut hub, rx) = hub_with(&[1], 2);
    hub.set_viewed_areas(1, "test:portal", nether(1)).unwrap();
    let level = hub.level(NETHER);
    let mut world = lit_columns(2);
    let mark = |world: &mut World, marks: Vec<[i32; 3]>| {
        std::sync::Arc::make_mut(world.chunks.get_mut(&(0, 0)).unwrap()).postprocess = marks;
    };
    mark(&mut world, vec![[3, 64, 3]]);
    run_level(&mut hub, level, &mut world);
    let mut first = wrapped_columns(&got(&rx[0]), ids::LEVEL_CHUNK_WITH_LIGHT);
    first.sort_unstable();
    assert_eq!(
        first,
        vec![
            (-1, -1),
            (-1, 0),
            (-1, 1),
            (0, -1),
            (0, 1),
            (1, -1),
            (1, 0),
            (1, 1)
        ]
    );
    mark(&mut world, Vec::new());
    hub.guests.update(0, |g| {
        g.batch_quota = 9.0;
        g.unacknowledged = 0;
    });
    hub.ticks += 1;
    run_level(&mut hub, level, &mut world);
    assert_eq!(
        wrapped_columns(&got(&rx[0]), ids::LEVEL_CHUNK_WITH_LIGHT),
        vec![(0, 0)]
    );
}

/// A column whose packet is too large to wrap is not counted in the batch, stays queued and is
/// not recorded as sent; a batch of none of them sends nothing.
#[test]
#[ignore = "daily"]
fn a_column_too_large_to_wrap_is_not_counted_as_sent() {
    use super::send::batch_runs;
    let (hub, _rx) = hub_with(&[1], 2);
    let world = lit_columns(1);
    let body = |key| {
        hub.encoder
            .body_in(
                crate::chunk::LevelShape::OVERWORLD,
                &world.chunks[&key],
                &world,
            )
            .unwrap()
    };
    // A LevelChunkWithLight id and 2 MiB after it: past a frame's limit once wrapped.
    let mut oversized = Writer::new();
    oversized.varint(ids::LEVEL_CHUNK_WITH_LIGHT);
    oversized.bytes(&vec![0; 1 << 21]);
    // The rejected column has a valid section payload. It must not escape
    // into the next accepted column's run.
    use sunrise_protocol::connection_groups::{self, Cell, Entry, Section};
    let group = || {
        C::CustomPayload(sunrise_protocol::packets::custom_payload::CustomPayload {
            channel: connection_groups::CHANNEL.into(),
            data: Section {
                pos: [9, 4, 1],
                entries: vec![Entry {
                    cell: Cell::of([0, 0, 0]),
                    group: Some(30),
                    appearance: None,
                }],
            }
            .encode()
            .unwrap(),
        })
        .encode()
    };
    let taken = [(3, false), (5, true), (8, false)];
    let bodies = [body((0, 0)), oversized.data.clone(), body((1, 0))];
    let (payloads, sent) = batch_runs(Level::Index(NETHER_INDEX), &taken, &bodies, |grouped| {
        if *grouped { vec![group()] } else { Vec::new() }
    });
    assert_eq!(sent, vec![3, 8], "the queue places of the columns sent");
    let mut columns = Vec::new();
    for payload in &payloads {
        let mut r = Reader::new(payload);
        let id = r.varint().unwrap();
        let Ok(C::CustomPayload(p)) = C::decode(id, r.rest()) else {
            panic!("not a custom payload");
        };
        let Message::Run { level, packets } =
            Message::decode_in(&p.data, viewed_levels::REVISION_3).unwrap()
        else {
            panic!("not a run");
        };
        assert_eq!(level, Level::Index(NETHER_INDEX));
        for packet in packets {
            let ScopedPacket::Play(id, body) = packet else {
                panic!("expected a vanilla packet");
            };
            let Ok(C::LevelChunkWithLight(c)) = C::decode(id, body) else {
                panic!("not a chunk");
            };
            columns.push((c.x, c.z));
        }
    }
    assert_eq!(columns, vec![(0, 0), (1, 0)]);
    let (payloads, sent) = batch_runs(
        Level::Index(NETHER_INDEX),
        &[(0, ())],
        &[oversized.data],
        |_| vec![group()],
    );
    assert!(payloads.is_empty() && sent.is_empty(), "no empty batch");
}

/// The level `id`'s wrapped chunks and forgets of `level`, in order.
fn columns_of(got: &[Got], level: i32, kind: i32) -> Vec<(i32, i32)> {
    got.iter()
        .filter_map(|g| match g {
            Got::Wrapped { level: l, id, body } if *l == level && *id == kind => {
                match C::decode(*id, body).unwrap() {
                    C::LevelChunkWithLight(p) => Some((p.x, p.z)),
                    C::ForgetLevelChunk(p) => Some((p.pos[0], p.pos[1])),
                    other => panic!("{other:?}"),
                }
            }
            _ => None,
        })
        .collect()
}

/// A travel (`change_level`, Respawn keep 3) into the Nether the client views: the Nether's
/// sent chunks are the player's own and are not sent again; the Overworld's two sent chunks are
/// a view of level 0, forgotten wrapped once they lingered 52 ticks, then closed. A second
/// travel, into the End it does not view, drops every view without `close`.
#[test]
#[ignore = "daily"]
fn a_travel_into_a_viewed_level_swaps_it_with_the_level_left() {
    let (mut hub, rx) = hub_with(&[1], 2);
    hub.set_viewed_areas(1, "test:portal", nether(1)).unwrap();
    hub.guests
        .update(0, |g| g.sent_chunks.extend([(0, 0), (1, 0)]));
    let level = hub.level(NETHER);
    let mut nether_world = lit_columns(1);
    run_level(&mut hub, level, &mut nether_world);
    assert_eq!(
        wrapped_columns(&got(&rx[0]), ids::LEVEL_CHUNK_WITH_LIGHT).len(),
        9
    );
    in_ctx(level, &mut nether_world, |ctx| {
        let change =
            hub.hub
                .begin_level_change(0, [8.5, 64.0, 8.5], 0.0, None, 0, ctx, &mut hub.slab);
        hub.hub.send_commands(
            0,
            hub.hub.commands_packet(
                hub.slab
                    .mode_view(hub.hub.guests[0].player)
                    .unwrap()
                    .permission,
            ),
        );
        hub.hub
            .finish_level_change(0, change, false, ctx, &mut hub.slab);
    });
    let g = &hub.guests[0];
    assert_eq!(g.dimension, NETHER);
    let mut own: Vec<_> = g.sent_chunks.iter().copied().collect();
    own.sort_unstable();
    let square: Vec<_> = (-1..=1)
        .flat_map(|x| (-1..=1).map(move |z| (x, z)))
        .collect();
    assert_eq!(own, square, "the view's chunks, the player's own");
    assert!(g.viewed.view(NETHER).is_none());
    let overworld = g.viewed.view("minecraft:overworld").unwrap();
    let mut kept: Vec<_> = overworld.sent.iter().copied().collect();
    kept.sort_unstable();
    assert_eq!(
        (overworld.level, kept),
        (viewed_levels::Level::Index(0), vec![(0, 0), (1, 0)])
    );
    let sent = got(&rx[0]);
    assert!(sent.contains(&Got::Plain(ids::RESPAWN)));
    // The Nether's pass sends none of its chunks again.
    hub.ticks += 1;
    hub.guests.update(0, |g| {
        g.batch_quota = 9.0;
        g.unacknowledged = 0;
    });
    run_level(&mut hub, level, &mut nether_world);
    let sent = got(&rx[0]);
    assert!(
        !sent.contains(&Got::Plain(ids::LEVEL_CHUNK_WITH_LIGHT)),
        "{sent:?}"
    );
    assert!(
        !sent.contains(&Got::Plain(ids::FORGET_LEVEL_CHUNK)),
        "{sent:?}"
    );
    // The Overworld's pass starts the linger; 52 ticks on, its chunks are forgotten, wrapped.
    let level = hub.level("minecraft:overworld");
    let mut overworld_world = lit_columns(1);
    let start = hub.ticks;
    run_level(&mut hub, level, &mut overworld_world);
    hub.ticks = start + 51;
    run_level(&mut hub, level, &mut overworld_world);
    assert!(columns_of(&got(&rx[0]), 0, ids::FORGET_LEVEL_CHUNK).is_empty());
    hub.ticks = start + 52;
    run_level(&mut hub, level, &mut overworld_world);
    let last = got(&rx[0]);
    let mut forgotten = columns_of(&last, 0, ids::FORGET_LEVEL_CHUNK);
    forgotten.sort_unstable();
    assert_eq!(forgotten, vec![(0, 0), (1, 0)]);
    let close = last.iter().position(|g| *g == Got::Close(0));
    let last_forget = last.iter().rposition(
        |g| matches!(g, Got::Wrapped { level: 0, id, .. } if *id == ids::FORGET_LEVEL_CHUNK),
    );
    assert!(close > last_forget, "closed once forgotten: {last:?}");
    // Into the End, not viewed: the Nether's view goes without `close`.
    let level = hub.level(NETHER);
    run_level(&mut hub, level, &mut nether_world);
    assert!(hub.guests[0].viewed.view(NETHER).is_none(), "its own");
    let level = hub.level("minecraft:the_end");
    let mut end_world = lit_columns(1);
    in_ctx(level, &mut end_world, |ctx| {
        let change =
            hub.hub
                .begin_level_change(0, [8.5, 64.0, 8.5], 0.0, None, 0, ctx, &mut hub.slab);
        hub.hub.send_commands(
            0,
            hub.hub.commands_packet(
                hub.slab
                    .mode_view(hub.hub.guests[0].player)
                    .unwrap()
                    .permission,
            ),
        );
        hub.hub
            .finish_level_change(0, change, false, ctx, &mut hub.slab);
    });
    let g = &hub.guests[0];
    assert!(g.viewed.views.is_empty(), "the Nether left is not kept");
    assert!(g.sent_chunks.is_empty());
    let sent = got(&rx[0]);
    assert!(!sent.iter().any(|g| matches!(g, Got::Close(_))), "{sent:?}");
}

/// The plain `ForgetLevelChunk`s a client was sent, in order.
fn plain_forgets(rx: &Receiver<Out>) -> Vec<(i32, i32)> {
    rx.try_iter()
        .flat_map(|o| match o {
            Out::Packet(body) => vec![body],
            Out::Packets(bodies) => bodies,
            Out::Disconnect(_) => Vec::new(),
        })
        .filter_map(|body| {
            let mut r = Reader::new(&body);
            let id = r.varint().unwrap();
            match C::decode(id, r.rest()) {
                Ok(C::ForgetLevelChunk(p)) => Some((p.pos[0], p.pos[1])),
                _ => None,
            }
        })
        .collect()
}

/// A swap hands the player the Nether view's chunks. Those the player's view doesn't track where
/// it arrives are forgotten, by x then z, as a vanilla view's leaving chunks are
/// (`PlayerChunkSender.dropChunk`); those it tracks stay sent.
#[test]
#[ignore = "daily"]
fn a_swap_forgets_the_views_chunks_past_the_players_view() {
    let (mut hub, rx) = hub_with(&[1], 2);
    hub.set_viewed_areas(1, "test:portal", nether(1)).unwrap();
    let level = hub.level(NETHER);
    let mut nether_world = lit_columns(1);
    run_level(&mut hub, level, &mut nether_world);
    // Columns the view holds that the player's view, around (0, 0), doesn't track.
    let r = hub.guests[0].view_distance;
    let past = [(r + 3, 0), (0, -(r + 3)), (r + 2, r + 2)];
    hub.guests.update(0, |g| {
        g.viewed.views.get_mut(NETHER).unwrap().sent.extend(past);
    });
    in_ctx(level, &mut nether_world, |ctx| {
        let change =
            hub.hub
                .begin_level_change(0, [8.5, 64.0, 8.5], 0.0, None, 0, ctx, &mut hub.slab);
        hub.hub.send_commands(
            0,
            hub.hub.commands_packet(
                hub.slab
                    .mode_view(hub.hub.guests[0].player)
                    .unwrap()
                    .permission,
            ),
        );
        hub.hub
            .finish_level_change(0, change, false, ctx, &mut hub.slab);
    });
    while rx[0].try_recv().is_ok() {}
    hub.ticks += 1;
    run_level(&mut hub, level, &mut nether_world);
    assert_eq!(
        plain_forgets(&rx[0]),
        vec![(0, -(r + 3)), (r + 2, r + 2), (r + 3, 0)]
    );
    let g = &hub.guests[0];
    assert!(past.iter().all(|key| !g.sent_chunks.contains(key)));
    assert!(g.sent_chunks.contains(&(0, 0)), "a tracked one stays sent");
}

/// A client of revision 1 does not swap worlds on a travel: into the Nether it views, the server
/// drops its views and the Overworld left, and sends the Nether's chunks again, plain, as its own.
#[test]
#[ignore = "daily"]
fn a_revision_1_client_is_not_switched() {
    let older = Answer {
        revision: 1,
        max_levels: 2,
    };
    let (mut hub, rx) = hub_answered(&[1], older);
    hub.set_viewed_areas(1, "test:portal", nether(1)).unwrap();
    hub.guests
        .update(0, |g| g.sent_chunks.extend([(0, 0), (1, 0)]));
    let level = hub.level(NETHER);
    let mut nether_world = lit_columns(1);
    run_level(&mut hub, level, &mut nether_world);
    assert_eq!(
        wrapped_columns(&got(&rx[0]), ids::LEVEL_CHUNK_WITH_LIGHT).len(),
        9,
        "a revision-1 client still views levels"
    );
    in_ctx(level, &mut nether_world, |ctx| {
        let change =
            hub.hub
                .begin_level_change(0, [8.5, 64.0, 8.5], 0.0, None, 0, ctx, &mut hub.slab);
        hub.hub.send_commands(
            0,
            hub.hub.commands_packet(
                hub.slab
                    .mode_view(hub.hub.guests[0].player)
                    .unwrap()
                    .permission,
            ),
        );
        hub.hub
            .finish_level_change(0, change, false, ctx, &mut hub.slab);
    });
    let g = &hub.guests[0];
    assert!(g.viewed.views.is_empty(), "no view kept, none taken over");
    assert!(g.sent_chunks.is_empty());
    hub.ticks += 1;
    hub.guests.update(0, |g| {
        g.batch_quota = 9.0;
        g.unacknowledged = 0;
    });
    run_level(&mut hub, level, &mut nether_world);
    let sent = got(&rx[0]);
    assert!(sent.contains(&Got::Plain(ids::RESPAWN)));
    let plain = sent
        .iter()
        .filter(|g| **g == Got::Plain(ids::LEVEL_CHUNK_WITH_LIGHT))
        .count();
    assert_eq!(plain, 9, "the Nether sent again as its own: {sent:?}");
    assert!(
        !sent
            .iter()
            .any(|g| matches!(g, Got::Open(_) | Got::Close(_)))
    );
}

/// The entity ids of `kind` (`AddEntity` or `RemoveEntities`) the client was sent wrapped in the
/// Nether's runs, in order.
fn wrapped_entities(got: &[Got], kind: i32) -> Vec<i32> {
    got.iter()
        .filter_map(|g| match g {
            Got::Wrapped { level, id, body } if *level == NETHER_INDEX && *id == kind => {
                match C::decode(*id, body).unwrap() {
                    C::AddEntity(p) => Some(vec![p.id]),
                    C::RemoveEntities(p) => Some(p.ids),
                    other => panic!("{other:?}"),
                }
            }
            _ => None,
        })
        .flatten()
        .collect()
}

/// A player of a viewed level that respawns (`ServerEntity.removePairing`, then a new entity):
/// the viewer's view forgets it and is sent its removal, wrapped, then a fresh `AddEntity`.
#[test]
#[ignore = "daily"]
fn a_respawned_player_is_removed_from_a_view_and_added_again() {
    let (mut hub, rx) = hub_with(&[1, 2], 2);
    hub.set_viewed_areas(1, "test:portal", nether(1)).unwrap();
    hub.guests.update(1, |g| g.dimension = NETHER.into());
    hub.set_position(1, [8.5, 64.0, 8.5]);
    let level = hub.level(NETHER);
    let mut world = lit_columns(1);
    for _ in 0..2 {
        run_level(&mut hub, level, &mut world);
        hub.ticks += 1;
    }
    let player = hub.guests[1].entity_id;
    let tracked = |hub: &Hub| {
        let view = hub.guests[0].viewed.view(NETHER).unwrap();
        view.tracker.is_tracking(player)
    };
    assert!(tracked(&hub), "the viewer's view tracks the player");
    assert!(wrapped_entities(&got(&rx[0]), ids::ADD_ENTITY).contains(&player));
    hub.respawned(player);
    assert!(!tracked(&hub));
    let removed = got(&rx[0]);
    assert_eq!(
        wrapped_entities(&removed, ids::REMOVE_ENTITIES),
        vec![player]
    );
    assert!(
        !removed.contains(&Got::Plain(ids::REMOVE_ENTITIES)),
        "not its own level's"
    );
    run_level(&mut hub, level, &mut world);
    assert_eq!(
        wrapped_entities(&got(&rx[0]), ids::ADD_ENTITY),
        vec![player],
        "a fresh AddEntity"
    );
    assert!(tracked(&hub));
}

/// The sounds a client was sent wrapped, with their level.
fn wrapped_sounds(got: &[Got]) -> Vec<(i32, sunrise_protocol::packets::play::Sound)> {
    got.iter()
        .filter_map(|g| match g {
            Got::Wrapped { level, id, body } if *id == ids::SOUND => {
                let Ok(C::Sound(p)) = C::decode(*id, body) else {
                    panic!("not a sound");
                };
                Some((*level, p))
            }
            _ => None,
        })
        .collect()
}

/// A sound in the Nether (#3983) reaches, wrapped, a viewer of revision 3 whose sent chunks hold
/// its chunk and one of whose areas has its centre chunk within the sound's broadcast distance
/// plus 16 blocks of it. A viewer without the chunk, one beyond the distance and a client of
/// revision 2 get nothing; nothing is sent plain.
#[test]
#[ignore = "daily"]
fn a_viewed_sound_reaches_a_viewer_holding_its_chunk_within_its_distance() {
    // 1 and 3 view a radius-3 square at (0, 0), 2 the one chunk (5, 0); 3 answered revision 2.
    let (mut hub, rx) = hub_with(&[1, 2, 3], 2);
    let square = |center, radius| vec![area(NETHER, center, radius, ChunkAreaMode::Loaded)];
    for (uuid, center, radius) in [(1, (0, 0), 3), (2, (5, 0), 0), (3, (0, 0), 3)] {
        hub.set_viewed_areas(uuid, "test:portal", square(center, radius))
            .unwrap();
    }
    hub.guests
        .update(2, |g| g.sender.viewed_levels.revision = 2);
    let nether_level = hub.level(NETHER);
    let mut world = lit_columns(5);
    // 49 columns at 9 a batch.
    for _ in 0..6 {
        for i in 0..3 {
            hub.guests.update(i, |g| {
                g.batch_quota = 9.0;
                g.unacknowledged = 0;
            });
        }
        run_level(&mut hub, nether_level, &mut world);
    }
    let held: Vec<_> = (0..3)
        .map(|i| hub.guests[i].viewed.view(NETHER).unwrap().sent.len())
        .collect();
    assert_eq!(held, [49, 1, 49]);
    for r in &rx {
        let _ = got(r);
    }
    // Chunk (3, 0): 3 chunks, 48 blocks, from the centre of 1's square; 2 chunks from 2's.
    let at = [56.5, 64.0, 8.25];
    hub.hub.sound(
        nether_level,
        "minecraft:block.anvil.land",
        at,
        1.0,
        1.25,
        4,
        None,
        &hub.slab,
    );
    assert_eq!(got(&rx[0]), [], "48 blocks is past 16 + 16");
    hub.hub.sound(
        nether_level,
        "minecraft:block.anvil.land",
        at,
        2.0,
        1.25,
        4,
        None,
        &hub.slab,
    );
    let sent = got(&rx[0]);
    assert!(sent.iter().all(|g| !matches!(g, Got::Plain(_))), "{sent:?}");
    let sounds = wrapped_sounds(&sent);
    assert_eq!(sounds.len(), 1, "48 blocks is within 32 + 16");
    let (level, sound) = &sounds[0];
    assert_eq!(*level, NETHER_INDEX);
    assert_eq!(
        sound.sound,
        (-1, Some(("minecraft:block.anvil.land".to_owned(), None)))
    );
    assert_eq!((sound.x, sound.y, sound.z), (452, 512, 66));
    assert_eq!((sound.source, sound.volume, sound.pitch), (4, 2.0, 1.25));
    assert_eq!(got(&rx[1]), [], "2 does not hold chunk (3, 0)");
    assert_eq!(got(&rx[2]), [], "3 answered revision 2");
    // A sound bound to an entity the view does not track is not sent to it.
    hub.hub.captured_sound(
        nether_level,
        &sunrise_game_data::sound_source::ServerSound {
            event: "minecraft:entity.goat.ram_impact".into(),
            position: [8.5, 64.0, 8.5],
            volume: 1.0,
            pitch: 1.0,
            source: 5,
            entity: Some(40),
            except_entity: None,
            seed: None,
        },
        None,
        &hub.slab,
    );
    assert_eq!(got(&rx[0]), []);
}

/// With no client viewing a level, or none holding a sound's chunk, no wrapped copy of the sound
/// is built.
#[test]
#[ignore = "daily"]
fn with_no_viewer_no_copy_is_built() {
    let (mut hub, rx) = hub_with(&[1], 2);
    let built = || -> Vec<u8> { panic!("a copy was built") };
    hub.send_viewed_sound(NETHER, [8.5, 64.0, 8.5], 16.0, None, built);
    hub.set_viewed_areas(1, "test:portal", nether(1)).unwrap();
    let level = hub.level(NETHER);
    run_level(&mut hub, level, &mut lit_columns(2));
    assert_eq!(
        wrapped_columns(&got(&rx[0]), ids::LEVEL_CHUNK_WITH_LIGHT).len(),
        9
    );
    hub.send_viewed_sound("minecraft:the_end", [8.5, 64.0, 8.5], 16.0, None, built);
    hub.send_viewed_sound(NETHER, [40.5, 64.0, 8.5], 16.0, None, built);
    assert_eq!(got(&rx[0]), []);
}

/// The levels past vanilla's three that the server has open now, as runtime levels open and
/// close (`Hub.config.levels`).
fn open_levels(hub: &mut Hub, ids: &[&'static str]) {
    let extra: Vec<_> = ids
        .iter()
        .map(|&id| crate::chunk::ExtraLevel {
            id,
            dimension_type: "minecraft:overworld",
            shape: crate::chunk::LevelShape::OVERWORLD,
        })
        .collect();
    hub.config.levels.extra = crate::chunk::ExtraLevels::new(extra);
}

/// Guest `i`'s client logged in now: it was told the levels open now.
fn log_in_now(hub: &mut Hub, i: usize) {
    let levels = hub.level_keys();
    hub.guests.update(i, |g| g.viewed.logged_in_with(levels));
}

/// The levels `got` opened.
fn opened(got: &[Got]) -> Vec<i32> {
    got.iter()
        .filter_map(|g| match g {
            Got::Open(level) => Some(*level),
            _ => None,
        })
        .collect()
}

/// A client of revision 3 or older names viewed levels by their index in the Login packet's
/// `levels`, and a level opened after it logged in (a runtime level) is not there: that client is
/// sent nothing of it, where an `open` at an index past its list would close its connection. A
/// client that logged in after the open views it at its index.
#[test]
#[ignore = "daily"]
fn a_level_opened_after_a_clients_login_is_not_viewed_by_an_older_client() {
    let (mut hub, rx) = hub_answered(&[1, 2], revision_3());
    open_levels(&mut hub, &["test:r"]);
    log_in_now(&mut hub, 1);
    for uuid in [1, 2] {
        let areas = vec![area("test:r", (0, 0), 1, ChunkAreaMode::Loaded)];
        hub.set_viewed_areas(uuid, "test:portal", areas).unwrap();
    }
    let level = hub.level("test:r");
    let mut world = lit_columns(1);
    run_level(&mut hub, level, &mut world);
    let before = got(&rx[0]);
    assert!(
        !before
            .iter()
            .any(|g| matches!(g, Got::Open(_) | Got::Wrapped { .. })),
        "{before:?}"
    );
    assert!(hub.guests[0].viewed.view("test:r").is_none());
    let after = got(&rx[1]);
    assert_eq!(opened(&after), vec![3], "{after:?}");
    assert!(!columns_of(&after, 3, ids::LEVEL_CHUNK_WITH_LIGHT).is_empty());
}

/// A viewed level keeps the index its client was told at Login when a level before it closes:
/// the server's own list shifts, the client's does not.
#[test]
#[ignore = "daily"]
fn a_viewed_level_keeps_its_login_index_after_a_level_before_it_closes() {
    let (mut hub, rx) = hub_with(&[1], 2);
    open_levels(&mut hub, &["test:a", "test:b"]);
    log_in_now(&mut hub, 0);
    open_levels(&mut hub, &["test:b"]);
    hub.close_views_of("test:a");
    let areas = vec![area("test:b", (0, 0), 1, ChunkAreaMode::Loaded)];
    hub.set_viewed_areas(1, "test:portal", areas).unwrap();
    let level = hub.level("test:b");
    let mut world = lit_columns(1);
    run_level(&mut hub, level, &mut world);
    let sent = got(&rx[0]);
    assert_eq!(opened(&sent), vec![4], "test:b's index at Login: {sent:?}");
    assert_eq!(columns_of(&sent, 4, ids::LEVEL_CHUNK_WITH_LIGHT).len(), 9);
}

/// A level that closes (a runtime level unloaded or deleted) closes its clients' views of it; once
/// open again under its id, it is opened and sent afresh, nothing of the old level counted as
/// sent.
#[test]
#[ignore = "daily"]
fn a_closed_levels_views_are_closed_and_a_reopen_is_sent_afresh() {
    let (mut hub, rx) = hub_with(&[1], 2);
    open_levels(&mut hub, &["test:r"]);
    log_in_now(&mut hub, 0);
    let areas = vec![area("test:r", (0, 0), 1, ChunkAreaMode::Loaded)];
    hub.set_viewed_areas(1, "test:portal", areas).unwrap();
    let level = hub.level("test:r");
    let mut world = lit_columns(1);
    run_level(&mut hub, level, &mut world);
    let first = got(&rx[0]);
    assert_eq!(columns_of(&first, 3, ids::LEVEL_CHUNK_WITH_LIGHT).len(), 9);
    open_levels(&mut hub, &[]);
    hub.close_views_of("test:r");
    assert_eq!(got(&rx[0]), vec![Got::Close(3)]);
    assert!(hub.guests[0].viewed.view("test:r").is_none());
    // Opened again: the area is still there.
    open_levels(&mut hub, &["test:r"]);
    let level = hub.level("test:r");
    hub.ticks += 1;
    hub.guests.update(0, |g| {
        g.batch_quota = 9.0;
        g.unacknowledged = 0;
    });
    let mut reopened = lit_columns(1);
    run_level(&mut hub, level, &mut reopened);
    let again = got(&rx[0]);
    assert_eq!(opened(&again), vec![3], "{again:?}");
    assert_eq!(columns_of(&again, 3, ids::LEVEL_CHUNK_WITH_LIGHT).len(), 9);
}

/// A travel out of a level opened after its client's Login, into a level it views, by a client
/// of revision 3: it cannot name the level left, so it does not swap (it drops its viewed worlds
/// and enters the Nether afresh), and the server does the same.
#[test]
#[ignore = "daily"]
fn a_travel_out_of_a_level_opened_after_login_does_not_swap_an_older_client() {
    let (mut hub, rx) = hub_answered(&[1], revision_3());
    open_levels(&mut hub, &["test:r"]);
    hub.level("test:r");
    hub.guests.update(0, |g| {
        g.dimension = "test:r".into();
        g.sent_chunks.extend([(0, 0), (1, 0)]);
    });
    hub.set_viewed_areas(1, "test:portal", nether(1)).unwrap();
    let level = hub.level(NETHER);
    let mut nether_world = lit_columns(1);
    run_level(&mut hub, level, &mut nether_world);
    assert_eq!(
        wrapped_columns(&got(&rx[0]), ids::LEVEL_CHUNK_WITH_LIGHT).len(),
        9
    );
    in_ctx(level, &mut nether_world, |ctx| {
        let change =
            hub.hub
                .begin_level_change(0, [8.5, 64.0, 8.5], 0.0, None, 0, ctx, &mut hub.slab);
        hub.hub.send_commands(
            0,
            hub.hub.commands_packet(
                hub.slab
                    .mode_view(hub.hub.guests[0].player)
                    .unwrap()
                    .permission,
            ),
        );
        hub.hub
            .finish_level_change(0, change, false, ctx, &mut hub.slab);
    });
    let g = &hub.guests[0];
    assert_eq!(g.dimension, NETHER);
    assert!(
        g.viewed.views.is_empty(),
        "test:r left is not kept as a view"
    );
    assert!(
        g.sent_chunks.is_empty(),
        "the Nether is sent again as its own"
    );
}

/// A client of revision 3: viewed levels by their Login index.
fn revision_3() -> Answer {
    Answer {
        revision: viewed_levels::REVISION_3,
        max_levels: 2,
    }
}

/// What a client of revision 4 was sent, in order: plain packets by id, and `sunrise:levels`
/// messages with their slot and epoch.
#[derive(Debug, PartialEq)]
enum Bound {
    Plain(i32),
    Open {
        slot: i32,
        epoch: i32,
        columns: u32,
        dimension: String,
    },
    Run {
        slot: i32,
        epoch: i32,
        ids: Vec<i32>,
    },
    Close {
        slot: i32,
        epoch: i32,
    },
    Swap {
        slot: i32,
        epoch: i32,
    },
}

fn got_bound(rx: &Receiver<Out>) -> Vec<Bound> {
    let bodies = rx.try_iter().flat_map(|o| match o {
        Out::Packet(body) => vec![body],
        Out::Packets(bodies) => bodies,
        Out::Disconnect(_) => Vec::new(),
    });
    let binding = |level| match level {
        viewed_levels::Level::Bound { slot, epoch } => (slot, epoch),
        other => panic!("not a binding: {other:?}"),
    };
    let mut out = Vec::new();
    for body in bodies {
        let mut r = Reader::new(&body);
        let id = r.varint().unwrap();
        let payload = match C::decode(id, r.rest()) {
            Ok(C::CustomPayload(p)) if p.channel == CHANNEL => p,
            _ => {
                out.push(Bound::Plain(id));
                continue;
            }
        };
        out.push(
            match Message::decode_in(&payload.data, viewed_levels::REVISION_4).unwrap() {
                Message::Open {
                    level,
                    columns,
                    spawn,
                } => {
                    let (slot, epoch) = binding(level);
                    Bound::Open {
                        slot,
                        epoch,
                        columns,
                        dimension: spawn.dimension,
                    }
                }
                Message::Run { level, packets } => {
                    let (slot, epoch) = binding(level);
                    let ids = packets
                        .iter()
                        .map(|packet| match packet {
                            ScopedPacket::Play(id, _) => *id,
                            ScopedPacket::ConnectionGroups(_) => {
                                panic!("expected a vanilla packet")
                            }
                        })
                        .collect();
                    Bound::Run { slot, epoch, ids }
                }
                Message::Close { level } => {
                    let (slot, epoch) = binding(level);
                    Bound::Close { slot, epoch }
                }
                Message::Swap { level } => {
                    let (slot, epoch) = binding(level);
                    Bound::Swap { slot, epoch }
                }
                Message::Far { .. } => unreachable!("no far below revision 5"),
            },
        );
    }
    out
}

/// The `open`s among `got`: slot, epoch, column cap and dimension.
fn bound_opens(got: &[Bound]) -> Vec<(i32, i32, u32, &str)> {
    got.iter()
        .filter_map(|g| match g {
            Bound::Open {
                slot,
                epoch,
                columns,
                dimension,
            } => Some((*slot, *epoch, *columns, dimension.as_str())),
            _ => None,
        })
        .collect()
}

/// The chunks `got` carried in runs of `slot` at `epoch`.
fn bound_chunks(got: &[Bound], slot: i32, epoch: i32) -> usize {
    got.iter()
        .map(|g| match g {
            Bound::Run {
                slot: s,
                epoch: e,
                ids,
            } if *s == slot && *e == epoch => ids
                .iter()
                .filter(|&&id| id == ids::LEVEL_CHUNK_WITH_LIGHT)
                .count(),
            _ => 0,
        })
        .sum()
}

/// A pass of the level `key` with a fresh batch quota; its row.
fn pass(hub: &mut Rig, key: &str, world: &mut World) -> HubLevelId {
    let level = hub.level(key);
    hub.ticks += 1;
    for i in 0..hub.guests.len() {
        hub.guests.update(i, |g| {
            g.batch_quota = 9.0;
            g.unacknowledged = 0;
        });
    }
    run_level(hub, level, world);
    level
}

/// A client of revision 4 views a level opened after its Login: each `open` binds the first
/// free slot below its cap with the next epoch and says the server's column cap. A closed level's
/// `close` names its binding, and the slot it frees is bound again with a new epoch. A client of
/// revision 3, logged in at the same time, is sent nothing of those levels.
#[test]
#[ignore = "daily"]
fn a_level_opened_after_login_is_viewed_in_a_slot_from_revision_4() {
    let (mut hub, rx) = hub_bound(&[1]);
    hub.viewed.caps.loaded_per_player = 3000;
    open_levels(&mut hub, &["test:r", "test:s"]);
    let areas = |level: &str| vec![area(level, (0, 0), 1, ChunkAreaMode::Loaded)];
    let both = [areas("test:r"), areas("test:s")].concat();
    hub.set_viewed_areas(1, "test:portal", both).unwrap();
    let mut world = lit_columns(1);
    pass(&mut hub, "test:r", &mut world);
    let sent = got_bound(&rx[0]);
    assert_eq!(bound_opens(&sent), vec![(0, 0, 3000, "test:r")], "{sent:?}");
    assert_eq!(bound_chunks(&sent, 0, 0), 9);
    pass(&mut hub, "test:s", &mut world);
    let sent = got_bound(&rx[0]);
    assert_eq!(bound_opens(&sent), vec![(1, 1, 3000, "test:s")], "{sent:?}");
    assert_eq!(bound_chunks(&sent, 1, 1), 9);
    // test:r closes, and test:t takes its slot with a new epoch.
    open_levels(&mut hub, &["test:s"]);
    hub.close_views_of("test:r");
    assert_eq!(got_bound(&rx[0]), vec![Bound::Close { slot: 0, epoch: 0 }]);
    open_levels(&mut hub, &["test:s", "test:t"]);
    let both = [areas("test:s"), areas("test:t")].concat();
    hub.set_viewed_areas(1, "test:portal", both).unwrap();
    pass(&mut hub, "test:t", &mut world);
    let sent = got_bound(&rx[0]);
    assert_eq!(bound_opens(&sent), vec![(0, 2, 3000, "test:t")], "{sent:?}");
}

/// A client of revision 3 is sent at most 2048 columns of a level, all it keeps, and its areas are
/// checked against that, whatever the server's setting.
#[test]
#[ignore = "daily"]
fn a_client_of_revision_3_keeps_the_fixed_column_cap() {
    let (mut hub, _rx) = hub_with(&[1], 2);
    hub.viewed.caps.loaded_per_player = 3000;
    // A radius-24 `Loaded` area counts (2 × 24 + 3)² = 2601 chunks.
    let big = vec![area(NETHER, (0, 0), 24, ChunkAreaMode::Loaded)];
    assert!(matches!(
        hub.set_viewed_areas(1, "test:portal", big.clone()),
        Err(ChunkAreaRefusal::TooManyChunks { limit: 2048, .. })
    ));
    let (mut bound, _rx) = hub_bound(&[1]);
    bound.viewed.caps.loaded_per_player = 3000;
    assert_eq!(bound.set_viewed_areas(1, "test:portal", big), Ok(()));
}

/// From revision 4 a travel into a viewed level is followed, right after its Respawn, by a `swap`
/// naming the slot of the level entered and the next epoch, which the level left is bound to on
/// the server too. Here the level left is a runtime level opened after the client's Login.
#[test]
#[ignore = "daily"]
fn a_travel_is_followed_by_a_swap_from_revision_4() {
    let (mut hub, rx) = hub_bound(&[1]);
    open_levels(&mut hub, &["test:r"]);
    hub.level("test:r");
    hub.guests.update(0, |g| {
        g.dimension = "test:r".into();
        g.sent_chunks.extend([(0, 0), (1, 0)]);
    });
    hub.set_viewed_areas(1, "test:portal", nether(1)).unwrap();
    let mut nether_world = lit_columns(1);
    let level = pass(&mut hub, NETHER, &mut nether_world);
    let sent = got_bound(&rx[0]);
    assert_eq!(bound_opens(&sent), vec![(0, 0, 2048, NETHER)]);
    in_ctx(level, &mut nether_world, |ctx| {
        let change =
            hub.hub
                .begin_level_change(0, [8.5, 64.0, 8.5], 0.0, None, 0, ctx, &mut hub.slab);
        hub.hub.send_commands(
            0,
            hub.hub.commands_packet(
                hub.slab
                    .mode_view(hub.hub.guests[0].player)
                    .unwrap()
                    .permission,
            ),
        );
        hub.hub
            .finish_level_change(0, change, false, ctx, &mut hub.slab);
    });
    let sent = got_bound(&rx[0]);
    let respawn = sent.iter().position(|g| *g == Bound::Plain(ids::RESPAWN));
    let swap = sent
        .iter()
        .position(|g| *g == Bound::Swap { slot: 0, epoch: 1 });
    assert_eq!(swap, Some(respawn.expect("Respawn sent") + 1), "{sent:?}");
    let g = &hub.guests[0];
    let left = g.viewed.view("test:r").expect("test:r kept as a view");
    let mut kept: Vec<_> = left.sent.iter().copied().collect();
    kept.sort_unstable();
    assert_eq!(
        (left.level, kept),
        (
            viewed_levels::Level::Bound { slot: 0, epoch: 1 },
            vec![(0, 0), (1, 0)]
        )
    );
    assert_eq!(
        g.sent_chunks.len(),
        9,
        "the Nether's chunks, the player's own"
    );
}

/// With the epochs spent, the view of the level entered is closed before the travel's Respawn:
/// the client enters it as an ordinary Respawn, no `swap` is sent and nothing needs an epoch.
#[test]
#[ignore = "daily"]
fn a_travel_with_the_epochs_spent_closes_the_view_first() {
    let (mut hub, rx) = hub_bound(&[1]);
    hub.set_viewed_areas(1, "test:portal", nether(1)).unwrap();
    let mut nether_world = lit_columns(1);
    let level = pass(&mut hub, NETHER, &mut nether_world);
    got_bound(&rx[0]);
    hub.guests
        .update(0, |g| g.viewed.epochs = i64::from(i32::MAX) + 1);
    in_ctx(level, &mut nether_world, |ctx| {
        let change =
            hub.hub
                .begin_level_change(0, [8.5, 64.0, 8.5], 0.0, None, 0, ctx, &mut hub.slab);
        hub.hub.send_commands(
            0,
            hub.hub.commands_packet(
                hub.slab
                    .mode_view(hub.hub.guests[0].player)
                    .unwrap()
                    .permission,
            ),
        );
        hub.hub
            .finish_level_change(0, change, false, ctx, &mut hub.slab);
    });
    let sent = got_bound(&rx[0]);
    let close = sent
        .iter()
        .position(|g| *g == Bound::Close { slot: 0, epoch: 0 });
    let respawn = sent.iter().position(|g| *g == Bound::Plain(ids::RESPAWN));
    assert!(close.is_some() && close < respawn, "{sent:?}");
    assert!(!sent.iter().any(|g| matches!(g, Bound::Swap { .. })));
    let g = &hub.guests[0];
    assert!(g.viewed.views.is_empty());
    assert!(
        g.sent_chunks.is_empty(),
        "the Nether is sent again as its own"
    );
}

/// What a client was sent of its own level, in order: `far`s (kept, released) and the plain
/// chunks, forgets and block updates.
#[derive(Debug, PartialEq)]
enum OwnGot {
    Far(Vec<(i32, i32)>, Vec<(i32, i32)>),
    Chunk((i32, i32)),
    Forget((i32, i32)),
    Block([i32; 3]),
}

fn got_own(rx: &Receiver<Out>) -> Vec<OwnGot> {
    let bodies = rx.try_iter().flat_map(|o| match o {
        Out::Packet(body) => vec![body],
        Out::Packets(bodies) => bodies,
        Out::Disconnect(_) => Vec::new(),
    });
    let mut out = Vec::new();
    for body in bodies {
        let mut r = Reader::new(&body);
        let id = r.varint().unwrap();
        match C::decode(id, r.rest()) {
            Ok(C::CustomPayload(p)) if p.channel == CHANNEL => match Message::decode(&p.data) {
                Ok(Message::Far { kept, released }) => out.push(OwnGot::Far(kept, released)),
                other => panic!("not a far: {other:?}"),
            },
            Ok(C::LevelChunkWithLight(p)) => out.push(OwnGot::Chunk((p.x, p.z))),
            Ok(C::ForgetLevelChunk(p)) => out.push(OwnGot::Forget((p.pos[0], p.pos[1]))),
            Ok(C::BlockUpdate(p)) => out.push(OwnGot::Block(p.pos)),
            _ => {}
        }
    }
    out
}

/// A `Loaded` area's ticket loads its columns to full only: their ticket level isn't ticking, as
/// the view's must be for a chunk to go (`ChunkHolder.getChunkToSend`). Past the view, kept for
/// the area, they go all the same, in the tick the area is set, the centre first.
#[test]
#[ignore = "daily"]
fn an_own_level_area_sends_its_columns_though_its_ticket_only_loads_them() {
    use crate::ticket_levels::{ChunkTickets, Sources, ViewedTicket};
    let answer = Answer {
        revision: viewed_levels::REVISION_5,
        max_levels: 2,
    };
    let (mut hub, rx) = hub_answered(&[1], answer);
    let level = hub.level("minecraft:overworld");
    hub.guests.update(0, |g| {
        g.view_distance = 2;
        g.chunks_per_tick = 400.0;
        g.max_unacknowledged = 100;
    });
    let portal = vec![area(
        "minecraft:overworld",
        (300, 0),
        1,
        ChunkAreaMode::Loaded,
    )];
    hub.set_viewed_areas(1, "test:portal", portal).unwrap();
    let mut tickets = ChunkTickets::default();
    tickets.update(Some(Sources {
        players: vec![(0, 0)],
        viewed: vec![ViewedTicket {
            center: (300, 0),
            radius: 1,
            ticking: false,
        }],
        view_distance: 2,
        simulation_distance: 2,
        ..Default::default()
    }));
    let levels = tickets.levels();
    assert!(levels.loaded_full(300, 0) && !levels.loaded_ticking(300, 0));
    let mut world = lit_columns(4);
    let square: Vec<(i32, i32)> = (299..=301)
        .flat_map(|x| (-1..=1).map(move |z| (x, z)))
        .collect();
    for &(x, z) in &square {
        let mut chunk = crate::chunk::Chunk::empty(x, z);
        chunk.lit = true;
        world.chunks.insert((x, z), std::sync::Arc::new(chunk));
    }
    in_ctx(level, &mut world, |ctx| {
        ctx.ticking = Some(levels);
        let _ = hub
            .hub
            .tick_level(ctx, TrackPhase::Scheduled, None, &mut hub.slab);
    });
    let mut far: Vec<_> = (got_own(&rx[0]).into_iter())
        .filter_map(|g| match g {
            OwnGot::Chunk(key) if key.0 >= 299 => Some(key),
            _ => None,
        })
        .collect();
    assert_eq!(far.first(), Some(&(300, 0)), "the centre first");
    far.sort_unstable();
    assert_eq!(far, square);
}

/// From revision 5, an area in the player's own level 300 chunks away: `far` keeps its columns
/// before any of them goes, then they go in plain batches after the view's, stay through a move
/// of the view, and are tracked: a block change there reaches the client. A client of revision 4
/// in the same place holds the ticket and is sent nothing past its view. Withdrawn by every
/// player, the columns are forgotten 52 ticks later, then released.
#[test]
#[ignore = "daily"]
fn an_own_level_area_past_the_view_reaches_a_revision_5_client() {
    const OVERWORLD: &str = "minecraft:overworld";
    let answer = |revision| Answer {
        revision,
        max_levels: 2,
    };
    let (mut hub, rx) = hub_answered(&[1, 2], answer(viewed_levels::REVISION_5));
    let level = hub.level(OVERWORLD);
    hub.guests.update(1, |g| {
        g.sender.viewed_levels = answer(viewed_levels::REVISION_4)
    });
    for i in 0..2 {
        hub.guests.update(i, |g| {
            g.view_distance = 2;
            g.chunks_per_tick = 400.0;
            g.max_unacknowledged = 100;
        });
    }
    let portal = vec![area(OVERWORLD, (300, 0), 1, ChunkAreaMode::Loaded)];
    for uuid in [1, 2] {
        hub.set_viewed_areas(uuid, "test:portal", portal.clone())
            .unwrap();
    }
    assert_eq!(hub.viewed_tickets(OVERWORLD).len(), 2);
    let mut world = lit_columns(4);
    let square: Vec<(i32, i32)> = (299..=301)
        .flat_map(|x| (-1..=1).map(move |z| (x, z)))
        .collect();
    for &(x, z) in &square {
        let mut chunk = crate::chunk::Chunk::empty(x, z);
        chunk.lit = true;
        world.chunks.insert((x, z), std::sync::Arc::new(chunk));
    }
    let far = |got: &[OwnGot]| -> Vec<(i32, i32)> {
        let mut far: Vec<_> = (got.iter())
            .filter_map(|g| match g {
                OwnGot::Chunk(key) if key.0 >= 299 => Some(*key),
                _ => None,
            })
            .collect();
        far.sort_unstable();
        far
    };
    run_level(&mut hub, level, &mut world);
    let sent = got_own(&rx[0]);
    let OwnGot::Far(kept, released) = &sent[0] else {
        panic!("far first: {sent:?}");
    };
    assert_eq!(kept[0], (300, 0), "the centre first");
    let mut kept = kept.clone();
    kept.sort_unstable();
    assert_eq!((kept, released.len()), (square.clone(), 0));
    assert_eq!(far(&sent), square);
    let first_far = sent
        .iter()
        .position(|g| matches!(g, OwnGot::Chunk((x, _)) if *x >= 299));
    let last_near = sent
        .iter()
        .rposition(|g| matches!(g, OwnGot::Chunk((x, _)) if *x < 299));
    assert!(first_far > last_near, "after the view's: {sent:?}");
    assert!(hub.guests[0].tracks_chunk(OVERWORLD, (300, 0)));
    let older = got_own(&rx[1]);
    assert!(!older.iter().any(|g| matches!(g, OwnGot::Far(..))));
    assert!(far(&older).is_empty(), "nothing past its view: {older:?}");
    assert!(!hub.guests[1].tracks_chunk(OVERWORLD, (300, 0)));

    // The view moves two chunks east: what left it is forgotten, the area's columns are not.
    hub.set_position(0, [40.5, 64.0, 0.5]);
    hub.ticks = 11;
    run_level(&mut hub, level, &mut world);
    let moved = got_own(&rx[0]);
    assert!(moved.contains(&OwnGot::Forget((-3, 0))), "{moved:?}");
    assert!(
        !moved
            .iter()
            .any(|g| matches!(g, OwnGot::Forget((x, _)) if *x >= 299))
    );

    world.open_block_log();
    world.log_block_change((300 * 16 + 3, 64, 3));
    hub.ticks = 12;
    run_level(&mut hub, level, &mut world);
    assert!(got_own(&rx[0]).contains(&OwnGot::Block([4803, 64, 3])));
    assert!(!got_own(&rx[1]).contains(&OwnGot::Block([4803, 64, 3])));

    // Every player withdraws: the columns still linger and go.
    for uuid in [1, 2] {
        hub.set_viewed_areas(uuid, "test:portal", Vec::new())
            .unwrap();
    }
    hub.ticks = 20;
    run_level(&mut hub, level, &mut world);
    hub.ticks = 20 + LINGER - 1;
    run_level(&mut hub, level, &mut world);
    assert!(got_own(&rx[0]).is_empty(), "not before 52 ticks");
    hub.ticks = 20 + LINGER;
    run_level(&mut hub, level, &mut world);
    let last = got_own(&rx[0]);
    let mut forgotten: Vec<_> = (last.iter())
        .filter_map(|g| match g {
            OwnGot::Forget(key) => Some(*key),
            _ => None,
        })
        .collect();
    forgotten.sort_unstable();
    assert_eq!(forgotten, square);
    assert_eq!(last.last(), Some(&OwnGot::Far(Vec::new(), square)));
    assert!(!hub.guests[0].tracks_chunk(OVERWORLD, (300, 0)));
    assert!(!hub.viewed.active(), "nothing left on the server");
}
