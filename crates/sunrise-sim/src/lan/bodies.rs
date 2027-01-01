//! Player bodies as owned objects: an exact identity per body, the old body that a listener still holds
//! across a respawn, and the listener's own link to its current body.
use super::{
    BodyPartsRef,
    guest::{Guest, GuestKind},
    player_record::BodyGuard,
};
use crate::fast_hash::FxHashMap;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_BODY: AtomicU64 = AtomicU64::new(1);

/// One body's generation, allocated independently of the connection, the join order and the wire id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BodySeq(u64);

impl BodySeq {
    pub fn next() -> Self {
        Self(
            NEXT_BODY
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                .expect("player body generations exhausted"),
        )
    }
}

/// The exact handle of one body; a connection, profile or wire id alone never names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PlayerBodyId {
    conn: u32,
    kind: GuestKind,
    body: BodySeq,
}

impl PlayerBodyId {
    pub fn of(body: &Guest) -> Self {
        Self {
            conn: body.conn,
            kind: body.kind,
            body: body.body,
        }
    }

    pub fn conn(self) -> u32 {
        self.conn
    }

    /// The record-level guard this body draws: its body serial, unique across every body.
    pub fn guard(self) -> BodyGuard {
        BodyGuard::new(self.body.0).expect("body serials start at 1")
    }
}

/// What a listener's teleport writes, and samples for its acknowledgement baseline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodyPose {
    pub position: [f64; 3],
    pub previous_position: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
}

impl BodyPose {
    pub fn of(body: BodyPartsRef<'_>) -> Self {
        Self {
            position: body.body.position(),
            previous_position: body.presence.previous_position,
            yaw: body.yaw,
            pitch: body.pitch,
        }
    }
}

/// A body removed from its level that its listener still holds (`PlayerList.respawn`'s old player).
pub struct RetainedBody {
    id: PlayerBodyId,
    pub pose: BodyPose,
}

impl RetainedBody {
    pub fn id(&self) -> PlayerBodyId {
        self.id
    }
}

/// How an exact handle resolves against the roster and the retained bodies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyResolution {
    /// The body is the roster row at this index.
    Resident(usize),
    /// Removed from its level and kept by its listener.
    Retained,
    /// Nothing answers to it any more: released, replaced or never issued.
    Gone,
}

/// The retained bodies and each listener's link to its current body. Only listener transitions write a link:
/// admission, a respawn's adoption and removal. A roster rebuild never does.
#[derive(Default)]
pub struct BodyDirectory {
    retained: Vec<RetainedBody>,
    links: FxHashMap<u32, PlayerBodyId>, // LOOKUP
}

impl BodyDirectory {
    pub(super) fn admit(&mut self, body: &Guest) {
        self.links.insert(body.conn, PlayerBodyId::of(body));
    }

    /// The listener drops its body; a retained body it still held is released with it.
    pub(super) fn forget(&mut self, conn: u32) {
        self.links.remove(&conn);
        self.retained.retain(|body| body.id.conn != conn);
    }

    pub(super) fn clear(&mut self) {
        self.links.clear();
        self.retained.clear();
    }

    /// Takes the body in `row` out of its level: the listener keeps it and the row starts a fresh body.
    pub(super) fn retain(&mut self, row: &mut Guest, pose: BodyPose) -> PlayerBodyId {
        let id = PlayerBodyId::of(row);
        self.retained.push(RetainedBody { id, pose });
        row.body = BodySeq::next();
        id
    }

    /// The respawn returned: the listener adopts the fresh body and releases the old one.
    pub(super) fn adopt(&mut self, fresh: &Guest) -> Option<RetainedBody> {
        let old = self.links.insert(fresh.conn, PlayerBodyId::of(fresh))?;
        let at = self.retained.iter().position(|body| body.id == old)?;
        Some(self.retained.remove(at))
    }

    /// The body a listener holds: the retained one between a respawn's removal and its adoption.
    pub fn listener_body(&self, conn: u32) -> Option<PlayerBodyId> {
        self.links.get(&conn).copied()
    }

    pub fn retained(&self, id: PlayerBodyId) -> Option<&RetainedBody> {
        self.retained.iter().find(|body| body.id == id)
    }

    pub(super) fn retained_mut(&mut self, id: PlayerBodyId) -> Option<&mut RetainedBody> {
        self.retained.iter_mut().find(|body| body.id == id)
    }

    pub(super) fn is_retained(&self, id: PlayerBodyId) -> bool {
        self.retained(id).is_some()
    }
}
