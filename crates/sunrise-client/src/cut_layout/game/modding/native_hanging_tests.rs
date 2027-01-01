//! `entity_set_hanging_direction` and `entity_set_item_frame_rotation` on a server: a frame and a
//! painting turn and their bounds follow, a painting refuses up and down, a frame's item turns
//! with vanilla's wrap, and another kind is refused.
use super::native_entity_refs::tests::with_resident_game;
use mod_api::__private::entity_types as vt;
use mod_api::EntityId;
use sunrise_core::geometry::{Aabb, Direction, Vec3};
use sunrise_gameplay::game::server_side::ServerTurn;
use sunrise_gameplay_common::game::resident_state::LevelBodies;
use sunrise_sim::entities::{ItemFrame, Painting};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    entity_store::FamilyBody,
    key::EntityKey,
};

const FRAME: u32 = 900;
const PAINTING: u32 = 901;

fn entity_key(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

fn item_frame_body(lp: &ServerTurn) -> &ItemFrame {
    lp.common
        .lv
        .bodies
        .item_frames
        .get(entity_key(lp, FRAME).unwrap())
        .unwrap()
}

fn painting_body(lp: &ServerTurn) -> &Painting {
    lp.common
        .lv
        .bodies
        .paintings
        .get(entity_key(lp, PAINTING).unwrap())
        .unwrap()
}

/// A server's game with a south-facing item frame and painting hanging at 4, 70, 4 and 4, 70, 6.
fn with_hanging(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
    with_resident_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.with_turn(|game, lp| with_hanging_in(game, lp));
        test(game);
    });
}

fn hanging_frame() -> ItemFrame {
    ItemFrame {
        attachment_lifetime: Default::default(),
        pos: [4, 70, 4],
        facing: 3,
        glow: false,
        item: None,
        rotation: 0,
        drop_chance: 1.0,
        fixed: false,
        invisible: false,
        custom_name: None,
        check_interval: 0,
        ticks: 0,
    }
}

fn hanging_painting() -> Painting {
    Painting {
        attachment_lifetime: Default::default(),
        pos: [4, 70, 6],
        facing: 0,
        variant: Some("minecraft:kebab".into()),
        asset: None,
        width: 1,
        height: 1,
        check_interval: 0,
        ticks: 0,
    }
}

/// The centre and the store box of a hanging entity's `bounds()`.
fn hanging_geometry((lo, hi): ([f64; 3], [f64; 3])) -> (Vec3, Aabb) {
    let at = Vec3::new(
        (lo[0] + hi[0]) / 2.0,
        (lo[1] + hi[1]) / 2.0,
        (lo[2] + hi[2]) / 2.0,
    );
    let bounds = Aabb::new(
        Vec3::new(lo[0], lo[1], lo[2]),
        Vec3::new(hi[0], hi[1], hi[2]),
    );
    (at, bounds)
}

fn admit_hanging(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut ServerTurn,
    (id, kind): (u32, mod_api::EntityTypeKey),
    area: ([f64; 3], [f64; 3]),
    insert_body: impl FnOnce(&mut LevelBodies, EntityKey),
) {
    let (at, bounds) = hanging_geometry(area);
    let base = EntityBase::new(
        EntityId::new(id).unwrap(),
        kind,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
        game,
        lp,
        base,
        ColdBase::new(),
        bounds,
        FamilyBody::for_kind(kind),
        &[],
        true,
        insert_body,
    )
    .unwrap();
}

fn with_hanging_in(game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut ServerTurn) {
    let frame = hanging_frame();
    let area = frame.bounds();
    admit_hanging(
        game,
        lp,
        (FRAME, vt::ITEM_FRAME),
        area,
        move |bodies, key| {
            bodies.item_frames.insert(key, frame);
        },
    );
    let painting = hanging_painting();
    let area = painting.bounds();
    admit_hanging(
        game,
        lp,
        (PAINTING, vt::PAINTING),
        area,
        move |bodies, key| {
            bodies.paintings.insert(key, painting);
        },
    );
    game.server.next_entity = game.server.next_entity.max(PAINTING);
}

#[cfg(feature = "client")]
fn with_hanging_replicas(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
) {
    let frame = hanging_frame();
    let (at, bounds) = hanging_geometry(frame.bounds());
    let key = game.admit_object_replica(lp, FRAME, vt::ITEM_FRAME, at, [0.0, 0.0], bounds);
    lp.common.lv.bodies.item_frames.insert(key, frame);
    let painting = hanging_painting();
    let (at, bounds) = hanging_geometry(painting.bounds());
    let key = game.admit_object_replica(lp, PAINTING, vt::PAINTING, at, [0.0, 0.0], bounds);
    lp.common.lv.bodies.paintings.insert(key, painting);
}

#[cfg(feature = "client")]
fn replica_painting(lp: &sunrise_client_gameplay::game::ClientTurn) -> &Painting {
    lp.common
        .lv
        .bodies
        .paintings
        .iter()
        .next()
        .map(|(_, painting)| painting)
        .unwrap()
}

/// Which axes of a box are thin (a hanging entity's depth).
fn thin((lo, hi): ([f64; 3], [f64; 3])) -> [bool; 3] {
    std::array::from_fn(|axis| hi[axis] - lo[axis] < 0.1)
}

#[test]
#[ignore = "daily"]
fn a_frame_turns_to_every_direction_and_its_bounds_follow() {
    with_hanging(|game| {
        game.with_turn(|game, lp| {
            let frame = game.entity(lp, FRAME).expect("the frame's handle");
            assert_eq!(thin(item_frame_body(lp).bounds()), [false, false, true]);
            assert!(game.entity_set_hanging_direction(lp, frame, Direction::West));
            assert_eq!(item_frame_body(lp).facing, 4);
            assert_eq!(thin(item_frame_body(lp).bounds()), [true, false, false]);
            assert!(game.entity_set_hanging_direction(lp, frame, Direction::Up));
            assert_eq!(item_frame_body(lp).facing, 1);
            assert_eq!(thin(item_frame_body(lp).bounds()), [false, true, false]);
            assert!(game.entity_set_hanging_direction(lp, frame, Direction::Down));
            assert_eq!(item_frame_body(lp).facing, 0);
            assert!(game.entity_set_hanging_direction(lp, frame, Direction::South));
            assert_eq!(item_frame_body(lp).facing, 3);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_painting_turns_only_to_a_horizontal_direction() {
    with_hanging(|game| {
        game.with_turn(|game, lp| {
            let painting = game.entity(lp, PAINTING).expect("the painting's handle");
            // Its 2D data value: south 0, west 1, north 2, east 3.
            assert!(game.entity_set_hanging_direction(lp, painting, Direction::East));
            assert_eq!(painting_body(lp).facing, 3);
            assert_eq!(thin(painting_body(lp).bounds()), [true, false, false]);
            assert!(game.entity_set_hanging_direction(lp, painting, Direction::North));
            assert_eq!(painting_body(lp).facing, 2);
            assert!(!game.entity_set_hanging_direction(lp, painting, Direction::Up));
            assert!(!game.entity_set_hanging_direction(lp, painting, Direction::Down));
            assert_eq!(
                painting_body(lp).facing,
                2,
                "a refused direction changes nothing"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_frames_item_turns_with_vanillas_wrap_and_other_kinds_are_refused() {
    with_hanging(|game| {
        game.with_turn(|game, lp| {
            let frame = game.entity(lp, FRAME).expect("the frame's handle");
            let painting = game.entity(lp, PAINTING).expect("the painting's handle");
            assert!(game.entity_set_item_frame_rotation(lp, frame, 5));
            assert_eq!(item_frame_body(lp).rotation, 5);
            // ItemFrame.setRotation keeps `rotation % 8`.
            assert!(game.entity_set_item_frame_rotation(lp, frame, 13));
            assert_eq!(item_frame_body(lp).rotation, 5);
            assert!(game.entity_set_item_frame_rotation(lp, frame, 8));
            assert_eq!(item_frame_body(lp).rotation, 0);
            // A painting has no item to turn.
            assert!(!game.entity_set_item_frame_rotation(lp, painting, 2));
        });
    });
}

/// What the tracker would send for entity `id` now: its dirty slots, then its non-default values.
fn tracked_entries(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> Vec<sunrise_sim::lan::track::DataEntry> {
    use sunrise_sim::lan::{
        entity::TrackSource as _,
        track::{TrackKey, TrackTag},
    };
    let row = TrackKey::Entity(TrackTag { id });
    game.with_lan_live(lp, |live, keys| {
        assert!(keys.contains(&row), "the hanging entity is tracked");
        let mut entries = live
            .drain_dirty(
                row,
                sunrise_sim::lan::entity::RowDirt {
                    data: true,
                    attributes: true,
                },
            )
            .data;
        let mut current = Vec::new();
        live.non_default(row, &mut current);
        entries.extend(current);
        entries
    })
    .expect("a hub at rest")
}

/// The facing (`HangingEntity.DATA_DIRECTION`, entry 8) the tracker holds for entity `id`: its
/// value, or the default it sends once the value is left out (`ServerEntity.sendDirtyEntityData`).
fn tracked_facing(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> Option<i32> {
    use sunrise_protocol::entity_data::Value;
    let entries = tracked_entries(game, lp, id);
    let entry = entries.iter().find(|m| m.index == 8)?;
    match entry.value {
        Value::Id(facing) => Some(facing),
        _ => None,
    }
}

#[test]
#[ignore = "daily"]
fn a_hanging_entity_turned_back_to_south_is_sent_south() {
    super::native_guest_turn_tests::with_resident_guests(|game| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            with_hanging_in(game, lp);
            let frame = game.entity(lp, FRAME).expect("the frame's handle");
            let painting = game.entity(lp, PAINTING).expect("the painting's handle");
            for (entity, id, away) in [(frame, FRAME, 4), (painting, PAINTING, 4)] {
                assert!(game.entity_set_hanging_direction(lp, entity, Direction::West));
                assert_eq!(tracked_facing(game, lp, id), Some(away));
                // South is the default, left out of the entity's data: the clients still hold west
                // unless the default is sent.
                assert!(game.entity_set_hanging_direction(lp, entity, Direction::South));
                assert_eq!(tracked_facing(game, lp, id), Some(3));
            }
        })
    });
}

#[cfg(feature = "client")]
#[test]
#[ignore = "daily"]
fn a_client_turns_its_painting_with_the_servers_direction() {
    use sunrise_protocol::entity_data::{Value, serializer};
    super::native_entity_refs::tests::with_client_game(|game| {
        game.with_here(|game, lp| {
            let (pipe, _server) = sunrise_protocol::connection::Pipe::pair();
            game.connect_local(lp, pipe, "Paintings").unwrap();
            with_hanging_replicas(game, lp);
            let direction = |d| [(8, serializer::DIRECTION, Value::Id(d))];
            // West (3D value 4): the painting keeps its 2D value, 1.
            game.remote_object_data(lp, PAINTING as i32, &direction(4));
            assert_eq!(replica_painting(lp).facing, 1);
            // Up is no direction a painting takes: it stays.
            game.remote_object_data(lp, PAINTING as i32, &direction(1));
            assert_eq!(replica_painting(lp).facing, 1);
            // Back to south, the default the server sends: 0.
            game.remote_object_data(lp, PAINTING as i32, &direction(3));
            assert_eq!(replica_painting(lp).facing, 0);
        });
    });
}

/// `Entity.setInvisible` on an item frame (#5358): the handle reads and writes the frame's flag,
/// the tracker sends it in the shared flags (entry 0, bit `0x20`), and a painting, which keeps no
/// flag, is refused.
#[test]
#[ignore = "daily"]
fn a_frame_is_hidden_and_shown_through_its_handle() {
    use sunrise_protocol::entity_data::Value;
    sunrise_gameplay::game::native_guest_turn_tests::with_resident_guests(|game| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            with_hanging_in(game, lp);
            let frame = game.entity(lp, FRAME).expect("the frame's handle");
            let painting = game.entity(lp, PAINTING).expect("the painting's handle");
            let tracked_flags =
                |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                 lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                    tracked_entries(game, lp, FRAME).iter().find_map(|m| {
                        match (m.index, &m.value) {
                            (0, Value::Byte(flags)) => Some(*flags),
                            _ => None,
                        }
                    })
                };
            assert_eq!(game.entity_is_invisible(lp, frame), Some(false));
            assert!(game.entity_set_invisible(lp, frame, true));
            assert!(item_frame_body(lp).invisible);
            assert_eq!(game.entity_is_invisible(lp, frame), Some(true));
            assert_eq!(tracked_flags(game, lp), Some(0x20));
            assert!(game.entity_set_invisible(lp, frame, false));
            assert_eq!(game.entity_is_invisible(lp, frame), Some(false));
            assert_eq!(tracked_flags(game, lp), None);
            assert!(!game.entity_set_invisible(lp, painting, true));
            assert_eq!(game.entity_is_invisible(lp, painting), None);
        });
    });
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
