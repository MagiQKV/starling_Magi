//! `player_move`: a changed report is held for the mods, ruled on, and the inbox waits behind it.
use super::*;
pub(super) use crate::lan::guest::InboxItem;

pub(super) fn with_input_context_in<T>(
    level: crate::lan::hub::levels::HubLevelId,
    run: impl FnOnce(&mut TickCtx<'_>) -> T,
) -> T {
    let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
    let mut next_entity = 2;
    let border = crate::worldborder::WorldBorder::default();
    run(&mut TickCtx {
        level,
        game_time: 0,
        sea_level: 63,
        world: &mut world,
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
    })
}

pub(super) fn at(x: f64) -> S {
    S::MovePlayerPos(play::MovePlayerPos {
        x,
        y: 64.0,
        z: 0.0,
        flags: 1,
    })
}

/// A report that moves and claims no ground.
pub(super) fn walking(x: f64) -> S {
    S::MovePlayerPos(play::MovePlayerPos {
        x,
        y: 64.0,
        z: 0.0,
        flags: 0,
    })
}

pub(super) fn turned(yaw: f32) -> S {
    S::MovePlayerRot(play::MovePlayerRot {
        yaw,
        pitch: 0.0,
        flags: 1,
    })
}

pub(super) struct Standing {
    pub(super) hub: Hub,
    pub(super) slab: crate::lan::TestSlab,
}

impl std::ops::Deref for Standing {
    type Target = Hub;
    fn deref(&self) -> &Hub {
        &self.hub
    }
}

impl std::ops::DerefMut for Standing {
    fn deref_mut(&mut self) -> &mut Hub {
        &mut self.hub
    }
}

impl Standing {
    /// The position the guest's record holds.
    pub(super) fn position(&self) -> [f64; 3] {
        view_of(&self.hub, &self.slab, 0).body.position()
    }

    pub(super) fn resolve_move(&mut self, conn: u32, commit: bool) -> Option<CommittedMove> {
        self.hub.resolve_move(conn, commit, &mut self.slab)
    }
}

/// A hub at tick 10 whose guest 0 stands at `(0, 64, 0)`, entered its level at tick 0 and listens (or not).
pub(super) fn standing(listened: bool, inbox: Vec<S>) -> Standing {
    let (mut hub, _rx, mut slab) = hub_with_a_guest();
    hub.moves_listened = listened;
    // Long after the guest entered its level (tick 0): its first tick there is long past.
    hub.ticks = 10;
    {
        let mut body = parts_of(&hub, &mut slab, 0);
        body.seed([0.0, 64.0, 0.0]);
        *body.yaw = 0.0;
        *body.pitch = 0.0;
    }
    hub.guests.update(0, |g| {
        g.load_timeout = 0;
        g.first_good = [0.0, 64.0, 0.0];
        g.last_reported = ([0.0, 64.0, 0.0], [0.0, 0.0]);
        g.ticks = 1;
        g.inbox.extend(inbox.into_iter().map(InboxItem::uncredited));
    });
    Standing { hub, slab }
}

pub(super) fn drain(hub: &mut Standing) -> Vec<HostEvent> {
    let level = hub
        .hub
        .register_level(sunrise_core::level_key::LevelKey::OVERWORLD);
    with_input_context_in(level, |ctx| drain_ingress(&mut hub.hub, ctx, &mut hub.slab))
}

pub(super) fn moves(events: &[HostEvent]) -> Vec<u32> {
    events
        .iter()
        .filter_map(|e| match e {
            HostEvent::PlayerMove(conn) => Some(*conn),
            _ => None,
        })
        .collect()
}

pub(super) fn tick_end() -> S {
    S::ClientTickEnd(sunrise_protocol::packets::Empty)
}

/// The guest's accepted look as `[yaw, pitch]`.
fn look(hub: &Standing) -> [f32; 2] {
    let body = view_of(&hub.hub, &hub.slab, 0);
    [body.yaw, body.pitch]
}

#[test]
fn loading_blocks_movement_and_attacks_until_the_load_timeout_expires() {
    for (timeout, accepted) in [(2, false), (0, true)] {
        let mut hub = standing(false, vec![S::Attack(play::Attack { id: 7 }), walking(1.0)]);
        hub.guests.update(0, |g| {
            g.loaded = false;
            g.load_timeout = timeout;
        });
        let mut events = drain(&mut hub);
        // Delivering an attack yields before the following movement packet.
        events.extend(drain(&mut hub));
        assert_eq!(
            events.iter().any(|event| matches!(event,
            HostEvent::Packet(_, packet) if matches!(&**packet, S::Attack(_)))),
            accepted
        );
        assert_eq!(
            hub.position(),
            [if accepted { 1.0 } else { 0.0 }, 64.0, 0.0]
        );
        assert!(!hub.guests[0].loaded);
    }
}

#[test]
fn two_reports_in_one_tick_are_heard_in_order_each_from_the_one_before_when_both_pass() {
    let mut hub = standing(true, vec![turned(10.0), turned(20.0)]);
    let conn = hub.guests[0].conn;
    assert_eq!(moves(&drain(&mut hub)), [conn], "the first is held");
    assert_eq!(hub.guests[0].inbox.len(), 1, "the second keeps its place");
    assert_eq!(
        look(&hub),
        [0.0, 0.0],
        "nothing is applied before the ruling"
    );
    let first = hub.pending_move_report(conn).unwrap();
    assert_eq!(
        (first.from_rotation, first.to_rotation),
        ([0.0, 0.0], [10.0, 0.0])
    );
    hub.resolve_move(conn, true);
    assert_eq!(look(&hub), [10.0, 0.0]);
    assert_eq!(moves(&drain(&mut hub)), [conn]);
    let second = hub.pending_move_report(conn).unwrap();
    assert_eq!(
        (second.from_rotation, second.to_rotation),
        ([10.0, 0.0], [20.0, 0.0])
    );
    hub.resolve_move(conn, true);
    assert_eq!(look(&hub), [20.0, 0.0]);
    assert!(hub.guests[0].inbox.is_empty());
}

#[test]
fn a_veto_of_the_first_of_two_reports_in_one_tick_corrects_and_the_second_is_not_heard() {
    let mut hub = standing(true, vec![turned(10.0), turned(20.0)]);
    let conn = hub.guests[0].conn;
    assert_eq!(moves(&drain(&mut hub)), [conn]);
    hub.resolve_move(conn, false);
    assert_eq!(look(&hub), [0.0, 0.0], "the vetoed report is not applied");
    assert!(hub.guests[0].awaiting_teleport.is_some());
    // The second waited behind it, and meets the unconfirmed correction: only the server's own
    // handling of a report that arrives then, no hearing. While a teleport is awaited a report
    // keeps its rotation and loses its position, as the awaiting check does.
    assert!(moves(&drain(&mut hub)).is_empty());
    assert!(hub.guests[0].pending_move.is_none());
    assert!(hub.guests[0].inbox.is_empty());
    assert_eq!(look(&hub), [20.0, 0.0]);
}

#[test]
fn two_reports_in_one_tick_with_no_listener_are_committed_at_once_in_order() {
    let mut hub = standing(false, vec![turned(10.0), turned(20.0)]);
    assert!(moves(&drain(&mut hub)).is_empty());
    assert_eq!(look(&hub), [20.0, 0.0]);
    assert!(hub.guests[0].pending_move.is_none());
    assert!(hub.guests[0].inbox.is_empty());
}

#[test]
fn the_end_of_the_client_tick_and_the_next_report_keep_their_order_behind_a_held_report() {
    let mut hub = standing(true, vec![at(0.5), tick_end(), at(0.75)]);
    let conn = hub.guests[0].conn;
    assert_eq!(moves(&drain(&mut hub)), [conn]);
    assert_eq!(hub.guests[0].inbox.len(), 2, "tick end and report wait");
    assert!(
        hub.guests[0].position_this_tick,
        "the tick end has not been read"
    );
    hub.resolve_move(conn, true);
    assert_eq!(moves(&drain(&mut hub)), [conn]);
    let g = &hub.guests[0];
    assert!(
        !g.disconnect_pending,
        "the tick end was read before the report, so it is not a second position in one client tick"
    );
    assert_eq!(hub.position(), [0.5, 64.0, 0.0]);
    let second = hub.pending_move_report(conn).unwrap();
    assert_eq!(
        (second.from, second.to),
        ([0.5, 64.0, 0.0], [0.75, 64.0, 0.0])
    );
}

#[test]
fn a_veto_drops_the_report_and_corrects_the_client() {
    let mut hub = standing(true, vec![at(0.5)]);
    let conn = hub.guests[0].conn;
    drain(&mut hub);
    let counter = hub.guests[0].teleport_counter;
    hub.resolve_move(conn, false);
    let g = &hub.guests[0];
    assert_eq!(
        hub.position(),
        [0.0, 64.0, 0.0],
        "the report is not applied"
    );
    assert_eq!(
        g.teleport_counter,
        counter + 1,
        "the client got the teleport correction"
    );
    assert_eq!(
        g.awaiting_teleport.map(|(_, at)| at),
        Some([0.0, 64.0, 0.0])
    );
    assert!(g.pending_move.is_none());
    assert!(g.moves.is_empty(), "its bookkeeping was skipped");
}

#[test]
fn a_report_that_changes_nothing_is_not_held() {
    let mut hub = standing(true, vec![at(0.0)]);
    let events = drain(&mut hub);
    assert!(moves(&events).is_empty(), "the same position is not heard");
    assert!(hub.guests[0].pending_move.is_none());
}

#[test]
fn a_turn_alone_is_held() {
    let mut hub = standing(true, vec![turned(30.0)]);
    let conn = hub.guests[0].conn;
    assert_eq!(moves(&drain(&mut hub)), [conn]);
    let report = hub.pending_move_report(conn).unwrap();
    assert_eq!(report.from, report.to, "only the look changed");
    assert_eq!(
        (report.from_rotation, report.to_rotation),
        ([0.0, 0.0], [30.0, 0.0])
    );
}

#[test]
fn with_no_listener_the_report_is_committed_in_place_and_nothing_is_held() {
    let mut hub = standing(false, vec![at(0.5)]);
    let events = drain(&mut hub);
    assert!(moves(&events).is_empty());
    let g = &hub.guests[0];
    assert_eq!(hub.position(), [0.5, 64.0, 0.0]);
    assert!(g.pending_move.is_none());
    assert!(g.inbox.is_empty());
}

/// `handleMovePlayer` still checks moves while the End credits show: a frozen guest who won
/// the game keeps its move, in order, and the frozen filter comes back.
#[test]
fn a_won_game_guests_move_survives_the_frozen_filter_once() {
    let mut hub = standing(false, vec![at(1.0), tick_end()]);
    let key = hub.guests[0].player;
    hub.slab.record_mut(key).unwrap().data.won_game = true;
    hub.guests.update(0, |g| g.held = true);
    hub.hub.keep_acknowledgements(0, &mut Vec::new(), &hub.slab);
    let kept: Vec<_> = hub.guests[0]
        .inbox
        .iter()
        .map(|entry| matches!(entry, InboxItem::Packet(S::MovePlayerPos(_), _)))
        .collect();
    assert_eq!(kept, [true, false]);
}

#[test]
fn interleaved_vehicle_walk_and_leave_capture_and_drain_in_commit_order() {
    use crate::ticket_levels::{ChunkTickets, Occupant, PlayerSectionEvent, Sources};

    let mut hub = standing(false, vec![]);
    let level = overworld(&hub.hub);
    let uuid = hub.guests[0].uuid;
    let first = Occupant::Guest(uuid);
    let key = hub.guests[0].player;
    hub.slab
        .body_parts(key)
        .unwrap()
        .body
        .set_position([15.5, 64.0, 0.0]);
    hub.guests.update(0, |g| {
        g.first_good = [15.5, 64.0, 0.0];
        g.last_reported = ([15.5, 64.0, 0.0], [0.0, 0.0]);
    });
    let _ = hub.hub.take_section_events(level, true);

    let sources = || {
        Some(Sources {
            players: Vec::new(),
            forced: Vec::new(),
            portal: Vec::new(),
            spawn: Vec::new(),
            dragon: None,
            viewed: Vec::new(),
            view_distance: 4,
            simulation_distance: 4,
        })
    };
    let mut tickets = ChunkTickets::default();
    tickets.update_occupied(&[(first, (0, 0))], sources());

    // Vehicle move commits first, then an ordinary walk crosses into chunk (1, 0), then disconnect.
    hub.hub.release_guest_tickets(0, Some((4, 0)), &hub.slab);
    hub.guests
        .update(0, |g| g.inbox.push_back(InboxItem::Packet(at(16.5), None)));
    drain(&mut hub);
    let _ = hub.hub.remove_guest(0, "disconnect", &mut hub.slab);

    let events = hub.hub.take_section_events(level, true);
    assert_eq!(
        events,
        [
            PlayerSectionEvent {
                occupant: first,
                to: Some((4, 0)),
            },
            PlayerSectionEvent {
                occupant: first,
                to: Some((1, 0)),
            },
            PlayerSectionEvent {
                occupant: first,
                to: None,
            },
        ]
    );
    for event in events {
        tickets.record_player_section_change(event.occupant, event.to);
    }
    tickets.update_occupied(&[], sources());
    assert!(tickets.spawn_candidates().next().is_none());
    assert!(hub.hub.take_section_events(level, true).is_empty());
}

#[test]
fn camera_selection_and_follow_queue_before_later_guest_move() {
    use crate::ticket_levels::{
        ChunkTickets, NaturalSpawnChunks, Occupant, PlayerSectionEvent, Sources,
    };
    use sunrise_core::position::SectionPos;

    let mut hub = standing(false, vec![]);
    let level = overworld(&hub.hub);
    let (tx2, _rx2) = std::sync::mpsc::channel();
    let mut walker = Guest::new(
        hub.slab.alloc_at([63.5, 64.0, 0.5]),
        crate::lan::Joined {
            conn: 2,
            uuid: 2,
            name: "Alice".into(),
            properties: Vec::new(),
            info: sunrise_protocol::packets::configuration::ClientInformation::new(8),
            brand: "vanilla".into(),
            sender: crate::lan::PlayerSender::new(tx2, std::sync::Arc::default()),
            latency: std::sync::Arc::new(std::sync::atomic::AtomicI32::new(0)),
            address: "127.0.0.1:25566".parse().unwrap(),
            expected: false,
        },
        2,
        [63.5, 64.0, 0.5],
        8,
    );
    walker.placed = true;
    walker.load_timeout = 0;
    walker.dimension = "minecraft:overworld".into();
    walker.level_entered = 0;
    walker.first_good = [63.5, 64.0, 0.5];
    walker.last_reported = ([63.5, 64.0, 0.5], [0.0, 0.0]);
    hub.hub.guests.push(walker, &mut hub.slab);
    hub.hub.record_guest_joined(0, &hub.slab);
    hub.hub.record_guest_joined(1, &hub.slab);
    let _ = hub.hub.take_section_events(level, true);

    let viewer = Occupant::Guest(hub.guests[0].uuid);
    let mover = Occupant::Guest(hub.guests[1].uuid);
    let sources = || {
        Some(Sources {
            players: Vec::new(),
            forced: Vec::new(),
            portal: Vec::new(),
            spawn: Vec::new(),
            dragon: None,
            viewed: Vec::new(),
            view_distance: 4,
            simulation_distance: 4,
        })
    };
    let mut tickets = ChunkTickets::default();
    tickets.update_occupied(&[(viewer, (0, 0)), (mover, (3, 0))], sources());

    // Simulate guest_set_camera: watching set, body teleported, then tickets released.
    let viewer_key = hub.guests[0].player;
    hub.slab.body_parts(viewer_key).unwrap().presence.watching = true;
    hub.hub.send_position_correction(
        0,
        Some([128.5, 64.0, 0.5]),
        0,
        [0.0; 3],
        0.0,
        None,
        &mut hub.slab,
    );
    hub.hub.release_guest_tickets(0, None, &hub.slab);

    // Simulate tick_guest_camera_one: body snaps to moving camera, then tickets follow.
    hub.slab
        .body_parts(viewer_key)
        .unwrap()
        .body
        .set_position([160.5, 64.0, 0.5]);
    hub.hub.release_guest_tickets(0, None, &hub.slab);

    // Ordinary guest crosses into chunk (4, 0) afterwards.
    hub.guests
        .update(1, |g| g.inbox.push_back(InboxItem::Packet(at(64.5), None)));
    drain(&mut hub);

    let events = hub.hub.take_section_events(level, true);
    assert_eq!(
        events,
        [
            PlayerSectionEvent {
                occupant: viewer,
                to: Some((8, 0)),
            },
            PlayerSectionEvent {
                occupant: viewer,
                to: Some((10, 0)),
            },
            PlayerSectionEvent {
                occupant: mover,
                to: Some((4, 0)),
            },
        ]
    );
    for event in events {
        tickets.record_player_section_change(event.occupant, event.to);
    }
    tickets.update_occupied(&[(viewer, (10, 0)), (mover, (4, 0))], sources());

    let mut expected = NaturalSpawnChunks::new();
    expected.add_player(SectionPos::new(0, 0, 0));
    expected.add_player(SectionPos::new(3, 0, 0));
    expected.remove_player(SectionPos::new(0, 0, 0));
    expected.add_player(SectionPos::new(8, 0, 0));
    expected.remove_player(SectionPos::new(8, 0, 0));
    expected.add_player(SectionPos::new(10, 0, 0));
    expected.remove_player(SectionPos::new(3, 0, 0));
    expected.add_player(SectionPos::new(4, 0, 0));
    let actual: Vec<_> = tickets.spawn_candidates().collect();
    let expected: Vec<_> = expected.candidates().collect();
    assert_eq!(actual, expected);
}

#[test]
fn local_player_movement_and_eligibility_queue_in_order_with_guests() {
    use crate::ticket_levels::{
        ChunkTickets, NaturalSpawnChunks, Occupant, PlayerSectionEvent, Sources,
    };
    use sunrise_core::position::SectionPos;

    let mut hub = standing(false, vec![]);
    let level = overworld(&hub.hub);
    let key = hub.guests[0].player;
    hub.slab
        .body_parts(key)
        .unwrap()
        .body
        .set_position([63.5, 64.0, 0.5]);
    hub.guests.update(0, |g| {
        g.first_good = [63.5, 64.0, 0.5];
        g.last_reported = ([63.5, 64.0, 0.5], [0.0, 0.0]);
    });
    hub.hub.record_guest_joined(0, &hub.slab);
    hub.hub
        .sync_local_seat("minecraft:overworld", (0, 0), false);
    let _ = hub.hub.take_section_events(level, false);

    let guest = Occupant::Guest(hub.guests[0].uuid);
    let sources = || {
        Some(Sources {
            players: Vec::new(),
            forced: Vec::new(),
            portal: Vec::new(),
            spawn: Vec::new(),
            dragon: None,
            viewed: Vec::new(),
            view_distance: 4,
            simulation_distance: 4,
        })
    };
    let mut tickets = ChunkTickets::default();
    tickets.update_occupied(&[(Occupant::Local, (0, 0)), (guest, (3, 0))], sources());

    // Local player crosses first, guest crosses second, then local becomes spectator.
    hub.hub
        .sync_local_seat("minecraft:overworld", (5, 0), false);
    hub.guests
        .update(0, |g| g.inbox.push_back(InboxItem::Packet(at(64.5), None)));
    drain(&mut hub);
    hub.hub.sync_local_seat("minecraft:overworld", (5, 0), true);

    let events = hub.hub.take_section_events(level, false);
    assert_eq!(
        events,
        [
            PlayerSectionEvent {
                occupant: Occupant::Local,
                to: Some((5, 0)),
            },
            PlayerSectionEvent {
                occupant: guest,
                to: Some((4, 0)),
            },
            PlayerSectionEvent {
                occupant: Occupant::Local,
                to: None,
            },
        ]
    );
    for event in events {
        tickets.record_player_section_change(event.occupant, event.to);
    }
    tickets.update_occupied(&[(guest, (4, 0))], sources());

    let mut expected = NaturalSpawnChunks::new();
    expected.add_player(SectionPos::new(0, 0, 0));
    expected.add_player(SectionPos::new(3, 0, 0));
    expected.remove_player(SectionPos::new(0, 0, 0));
    expected.add_player(SectionPos::new(5, 0, 0));
    expected.remove_player(SectionPos::new(3, 0, 0));
    expected.add_player(SectionPos::new(4, 0, 0));
    expected.remove_player(SectionPos::new(5, 0, 0));
    let actual: Vec<_> = tickets.spawn_candidates().collect();
    let expected: Vec<_> = expected.candidates().collect();
    assert_eq!(actual, expected);
}
