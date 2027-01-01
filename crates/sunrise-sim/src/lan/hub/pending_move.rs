//! A movement report the mods may veto (`player_move`): held on the guest, ruled on by the game.
//!
//! With a listener, a validated report that changes the player's position or look is not committed
//! in the poll. The hub keeps it on the guest, tells the game ([`HostEvent::PlayerMove`]) and stops
//! reading that guest's inbox, so the player's later reports stay in order behind it; the game rules
//! on it in the same tick and the inbox goes on from there (the turn pauses as it does for a raw
//! payload). The game
//! fires the hook with nothing of the hub borrowed and calls [`Hub::resolve_move`]: commit, or drop
//! and correct the client to the accepted position and look. With no listener,
//! [`Hub::accept_move`] commits at once. Either way, the game completes the effects of an
//! accepted move before the inbox resumes.
//!
//! Not heard, and committed in place: a player's first tick in a level (the tick after a join or a
//! level change), the confirmation of a teleport, and a passage crossing. A report that arrives
//! while a teleport is unconfirmed never gets here (the hub only applies its rotation), so the
//! correction a veto sends is not heard either.

use super::{Guest, HostEvent, Hub, HubLevelId};
use crate::lan::{PlayerBodies, guest::GuestMove, player_parts::NO_RECORD};
use crate::ticket_levels::{Occupant, PlayerSectionEvent};
use sunrise_core::geometry::Vec3;

/// How many ticks a report may stay pending, the tick it was held at the first of them: it can be
/// ruled on up to the 20th tick, and the 21st finds it out of time, dropped with the correction and
/// never committed.
pub const MOVE_PENDING_TICKS: u64 = 20;

/// Whether the mods hear a validated report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hearing {
    /// A report from the player's own movement: heard when a mod listens and it changes something.
    Heard,
    /// The confirmation of a teleport: validated and committed in place. The last reported
    /// location stays the teleport's destination.
    Confirmation,
    /// A passage crossing, whose caller reads the position at once: committed in place.
    Crossing,
}

/// A movement report that passed the server's own checks (`handlePlayerPositionChange`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Accepted {
    pub to: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub flags: u8,
    /// The box rests on something at `to`.
    pub stands: bool,
    /// `clientIsFloating`, from this report.
    pub floating: bool,
}

/// An [`Accepted`] report waiting for the mods, and what it was accepted against.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingMove {
    pub report: Accepted,
    /// The hub tick it was held at.
    pub since: u64,
    /// The guest's teleport counter and level then: a teleport or a level change since drops it.
    pub teleports: i32,
    pub dimension: String,
    /// The last reported location when it was held: what the hook is told it moves from.
    pub from: ([f64; 3], [f32; 2]),
    /// The hub paused the guest's turn for the ruling already (once: a report nobody rules on does
    /// not pause it again, so it cannot stall the tick).
    pub paused: bool,
}

/// What the hook is told: the last reported location and the report.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MoveReport {
    pub player: u128,
    pub from: [f64; 3],
    pub from_rotation: [f32; 2],
    pub to: [f64; 3],
    pub to_rotation: [f32; 2],
}

/// A guest's ticket section change as it was accepted, for the ticket owner of the level named `dimension`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuestSection {
    pub dimension: String,
    pub event: PlayerSectionEvent,
    pub spectator: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AcceptedSeat {
    dimension: String,
    chunk: (i32, i32),
    spectator: bool,
}

/// The committed position and the pre-move state needed by the game's movement effects.
#[derive(Clone, Copy, Debug)]
pub struct CommittedMove {
    pub movement: GuestMove,
    pub horizontal_collision: bool,
    pub from: [f64; 3],
    pub jump_yaw: Option<f32>,
}

impl Hub {
    /// Commits the validated report `m` of guest `i`, or holds it for the mods when one listens, it
    /// is `Heard` and it changes the position or the look. A passenger never gets here (its vehicle
    /// carries it).
    pub(super) fn accept_move(
        &mut self,
        i: usize,
        m: Accepted,
        hearing: Hearing,
        events: &mut Vec<HostEvent>,
        players: &mut impl PlayerBodies,
    ) {
        if hearing == Hearing::Heard && self.moves_listened && self.move_changes(i, &m) {
            let (since, conn) = (self.ticks, self.guests[i].conn);
            let (teleports, dimension) = {
                let g = &self.guests[i];
                (g.teleport_counter, g.dimension.clone())
            };
            let held = PendingMove {
                report: m,
                since,
                teleports,
                dimension,
                from: self.guests[i].last_reported,
                paused: false,
            };
            // The report is the new baseline before the listener runs.
            let heard = (m.to, [m.yaw, m.pitch.clamp(-90.0, 90.0)]);
            self.guests.update(i, |g| {
                g.last_reported = heard;
                g.pending_move = Some(held);
            });
            events.push(HostEvent::PlayerMove(conn));
            return;
        }
        let committed = self.commit_move(i, m, players);
        if self.dispatch_move_effects {
            events.push(HostEvent::AcceptedMove(self.guests[i].conn, committed));
        }
        // Committed in place: the baseline follows it, except on a teleport's confirmation, which
        // leaves it at the teleport's destination.
        if hearing != Hearing::Confirmation {
            let seen = (m.to, [m.yaw, m.pitch.clamp(-90.0, 90.0)]);
            self.guests.update(i, |g| g.last_reported = seen);
        }
    }

    /// The report differs from the last reported location, and is not of the player's first tick
    /// in its level: the tick after it entered (a join, a level change) is not heard, the next is.
    fn move_changes(&self, i: usize, m: &Accepted) -> bool {
        let g = &self.guests[i];
        self.ticks > g.level_entered + 1
            && (m.to != g.last_reported.0
                || [m.yaw, m.pitch.clamp(-90.0, 90.0)] != g.last_reported.1)
    }

    /// `handlePlayerPositionChange`'s commit: the report becomes the player's state.
    fn commit_move(
        &mut self,
        i: usize,
        m: Accepted,
        players: &mut impl PlayerBodies,
    ) -> CommittedMove {
        let Accepted {
            to,
            yaw,
            pitch,
            flags,
            stands,
            floating,
        } = m;
        let spectator = players
            .mode_view(self.guests[i].player)
            .expect(NO_RECORD)
            .spectator();
        let mut body = players.body_parts(self.guests[i].player).expect(NO_RECORD);
        let mut transition = None;
        let committed = self.guests.update(i, |g| {
            g.client_is_floating = floating;
            // Entity.move's verticalCollisionBelow, which the check above reads of the last move.
            g.rests_on_ground = stands;
            let was_in = g.ticket_chunk(body.view());
            g.accept_move(&mut body, to);
            let now_in = g.ticket_chunk(body.view());
            if g.placed && !g.is_fake() {
                transition = Some((Occupant::Guest(g.uuid), was_in, now_in));
            }
            // ServerChunkCache.move: its pairs are checked again.
            g.moved = true;
            let from = body.presence.previous_position;
            let position = body.body.view().position();
            let moved = [0, 1, 2].map(|k| position[k] - from[k]);
            let was_on_ground = body.body.view().on_ground();
            if g.moves.is_empty() {
                g.moves_from_ground = was_on_ground;
            }
            let on_ground = flags & 1 != 0;
            let jump_yaw =
                (was_on_ground && !on_ground && moved[1] > 0.0 && !spectator).then_some(*body.yaw);
            let movement = GuestMove {
                position,
                delta: moved,
                on_ground,
                sneaking: body.presence.sneaking,
            };
            g.moves.push(movement);
            *body.known_movement = Vec3::new(moved[0], moved[1], moved[2]);
            g.movement_this_tick = true;
            *body.yaw = yaw;
            *body.pitch = pitch.clamp(-90.0, 90.0);
            body.presence.head_yaw = *body.yaw;
            body.body.set_on_ground(on_ground);
            g.ticks = g.ticks.max(1);
            CommittedMove {
                movement,
                horizontal_collision: flags & 2 != 0,
                from,
                jump_yaw,
            }
        });
        if let Some((occupant, was_in, now_in)) = transition {
            let dimension = self.guests[i].dimension.clone();
            self.commit_seat_transition(occupant, dimension, now_in, spectator, Some(was_in));
        }
        committed
    }

    fn commit_seat_transition(
        &mut self,
        occupant: Occupant,
        dimension: String,
        chunk: (i32, i32),
        spectator: bool,
        fallback_was: Option<(i32, i32)>,
    ) {
        if let Some(prev) = self.accepted_seats.get(&occupant) {
            if prev.dimension == dimension && prev.chunk == chunk && prev.spectator == spectator {
                return;
            }
            if prev.dimension != dimension {
                self.section_events.push(GuestSection {
                    dimension: prev.dimension.clone(),
                    event: PlayerSectionEvent { occupant, to: None },
                    spectator: false,
                });
            }
            self.accepted_seats.insert(
                occupant,
                AcceptedSeat {
                    dimension: dimension.clone(),
                    chunk,
                    spectator,
                },
            );
            self.section_events.push(GuestSection {
                dimension,
                event: PlayerSectionEvent {
                    occupant,
                    to: Some(chunk),
                },
                spectator,
            });
            return;
        }
        self.accepted_seats.insert(
            occupant,
            AcceptedSeat {
                dimension: dimension.clone(),
                chunk,
                spectator,
            },
        );
        if fallback_was.is_none_or(|was| was != chunk) {
            self.section_events.push(GuestSection {
                dimension,
                event: PlayerSectionEvent {
                    occupant,
                    to: Some(chunk),
                },
                spectator,
            });
        }
    }

    pub fn record_guest_section_move(
        &mut self,
        i: usize,
        to: (i32, i32),
        players: &impl PlayerBodies,
    ) {
        let g = &self.guests[i];
        if !g.placed || g.is_fake() {
            return;
        }
        let spectator = players
            .mode_view(g.player)
            .is_some_and(|mode| mode.spectator());
        let dimension = g.dimension.clone();
        let occupant = Occupant::Guest(g.uuid);
        self.commit_seat_transition(occupant, dimension, to, spectator, None);
    }

    pub fn release_guest_tickets(
        &mut self,
        i: usize,
        to: Option<(i32, i32)>,
        players: &impl PlayerBodies,
    ) {
        let was_in = self.guests[i].ticket_chunk(self.body_of(i, players));
        self.guests.update(i, |g| {
            g.release_tickets();
            g.moved = true;
        });
        let g = &self.guests[i];
        if !g.placed || g.is_fake() {
            return;
        }
        let now_in = to.unwrap_or_else(|| g.ticket_chunk(self.body_of(i, players)));
        let spectator = players
            .mode_view(g.player)
            .is_some_and(|mode| mode.spectator());
        let dimension = g.dimension.clone();
        let occupant = Occupant::Guest(g.uuid);
        self.commit_seat_transition(occupant, dimension, now_in, spectator, Some(was_in));
    }

    pub fn sync_local_seat(&mut self, dimension: &str, chunk: (i32, i32), spectator: bool) {
        self.commit_seat_transition(
            Occupant::Local,
            dimension.to_owned(),
            chunk,
            spectator,
            None,
        );
    }

    pub fn clear_local_seat_in(&mut self, dimension: &str) {
        let in_dim = self
            .accepted_seats
            .get(&Occupant::Local)
            .is_some_and(|seat| seat.dimension == dimension);
        if in_dim {
            self.accepted_seats.remove(&Occupant::Local);
            self.section_events.push(GuestSection {
                dimension: dimension.to_owned(),
                event: PlayerSectionEvent {
                    occupant: Occupant::Local,
                    to: None,
                },
                spectator: false,
            });
        }
    }

    pub(in crate::lan) fn record_guest_joined(&mut self, i: usize, players: &impl PlayerBodies) {
        let g = &self.guests[i];
        if !g.placed || g.is_fake() {
            return;
        }
        let to = g.ticket_chunk(self.body_of(i, players));
        self.record_guest_section_move(i, to, players);
    }

    pub(in crate::lan) fn record_guest_left(&mut self, g: &Guest) {
        if !g.placed || g.is_fake() {
            return;
        }
        self.record_section_leave(g.dimension.clone(), g.uuid);
    }

    pub(in crate::lan) fn record_section_leave(&mut self, dimension: String, uuid: u128) {
        let occupant = Occupant::Guest(uuid);
        if self
            .accepted_seats
            .get(&occupant)
            .is_some_and(|seat| seat.dimension == dimension)
        {
            self.accepted_seats.remove(&occupant);
        }
        self.section_events.push(GuestSection {
            dimension,
            event: PlayerSectionEvent { occupant, to: None },
            spectator: false,
        });
    }

    /// The accepted section changes of the players in `level`, in arrival order; other levels' stay queued.
    pub fn take_section_events(
        &mut self,
        level: HubLevelId,
        spectators_load_chunks: bool,
    ) -> Vec<PlayerSectionEvent> {
        if self.section_events.is_empty() {
            return Vec::new();
        }
        let dimension = self.row(level).key.id().to_owned();
        let mut mine = Vec::new();
        for entry in std::mem::take(&mut self.section_events) {
            if entry.dimension == dimension {
                let to = match entry.event.to {
                    Some(chunk) if !entry.spectator || spectators_load_chunks => Some(chunk),
                    _ => None,
                };
                mine.push(PlayerSectionEvent {
                    occupant: entry.event.occupant,
                    to,
                });
            } else {
                self.section_events.push(entry);
            }
        }
        mine
    }

    /// Whether guest `i`'s inbox waits behind a pending report. A report past its time, or whose
    /// player teleported or changed level since, ends here: dropped, with the correction only when
    /// it simply ran out of time (a teleport has corrected the client itself).
    pub(super) fn holds_for_move(&mut self, i: usize, players: &mut impl PlayerBodies) -> bool {
        let Some(p) = &self.guests[i].pending_move else {
            return false;
        };
        if !self.pending_is_current(i, p) {
            self.guests.update(i, |g| g.pending_move = None);
            return false;
        }
        if self.move_expired(p) {
            self.guests.update(i, |g| g.pending_move = None);
            self.correct_move(i, players);
            return false;
        }
        true
    }

    /// Whether guest `i`'s turn pauses for the game's ruling on its held report (the turn goes on in
    /// the same tick once the game has ruled), with the credits of what it read handed to `events`.
    /// The first time only: a report nobody rules on does not pause it again.
    pub(super) fn pause_for_move(
        &mut self,
        i: usize,
        credits: &mut Vec<crate::lan::guest::InputCredit>,
        events: &mut Vec<HostEvent>,
    ) -> bool {
        let Some(_) = self.guests[i].pending_move.as_ref().filter(|p| !p.paused) else {
            return false;
        };
        self.guests.update(i, |g| {
            if let Some(p) = g.pending_move.as_mut() {
                p.paused = true;
            }
        });
        events.push(HostEvent::InputCredits(std::mem::take(credits)));
        true
    }

    /// The report has been pending for [`MOVE_PENDING_TICKS`] ticks already.
    fn move_expired(&self, p: &PendingMove) -> bool {
        self.ticks.saturating_sub(p.since) >= MOVE_PENDING_TICKS
    }

    fn pending_is_current(&self, i: usize, p: &PendingMove) -> bool {
        let g = &self.guests[i];
        g.teleport_counter == p.teleports && g.dimension == p.dimension
    }

    /// Sends the client back to the accepted position and look (the existing teleport correction).
    fn correct_move(&mut self, i: usize, players: &mut impl PlayerBodies) {
        let at = players
            .body_view(self.guests[i].player)
            .expect(NO_RECORD)
            .body
            .position();
        self.resend_teleport(i, Some(at), players);
    }

    /// What the hook is told of guest `conn`'s pending report, if it has one.
    pub fn pending_move_report(&self, conn: u32) -> Option<MoveReport> {
        let g = self.guest(conn)?;
        let p = g.pending_move.as_ref()?;
        Some(MoveReport {
            player: g.uuid,
            from: p.from.0,
            from_rotation: p.from.1,
            to: p.report.to,
            to_rotation: [p.report.yaw, p.report.pitch.clamp(-90.0, 90.0)],
        })
    }

    /// The mods ruled on guest `conn`'s pending report: `commit` applies it, otherwise (or when the
    /// ruling is past [`MOVE_PENDING_TICKS`]) it is dropped and the client corrected. Nothing happens if the player is gone or has no pending
    /// report any more (a disconnect, a teleport or a level change dropped it).
    pub fn resolve_move(
        &mut self,
        conn: u32,
        commit: bool,
        players: &mut impl PlayerBodies,
    ) -> Option<CommittedMove> {
        let i = self.guests.connection_index(conn)?;
        let p = self.guests.update(i, |g| g.pending_move.take())?;
        if !self.pending_is_current(i, &p) {
            return None;
        }
        // A ruling that comes too late is no ruling: out of time, the report is dropped.
        if !commit || self.move_expired(&p) {
            self.correct_move(i, players);
            return None;
        }
        Some(self.commit_move(i, p.report, players))
    }
}
