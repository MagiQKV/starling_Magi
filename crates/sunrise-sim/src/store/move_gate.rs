use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_world::{entity_move::MoverType, move_gate::MoveGate as WorldMoveGate};

use super::section_index::SectionSeat;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MoveRecord {
    pub cause: MoverType,
    pub requested: Vec3,
    pub applied: Vec3,
    pub from_pos: Vec3,
    pub to_pos: Vec3,
    pub from_section: Option<SectionSeat>,
    pub to_section: Option<SectionSeat>,
    pub bounds: Option<Aabb>,
    pub overridden: bool,
}

impl MoveRecord {
    #[inline]
    pub const fn section_changed(&self) -> bool {
        match (self.from_section, self.to_section) {
            (Some(a), Some(b)) => a.section != b.section,
            (None, None) => false,
            _ => true,
        }
    }

    #[inline]
    pub fn displacement(&self) -> Vec3 {
        self.from_pos.vector_to(self.to_pos)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MoveOutcome {
    Moved(MoveRecord),
    Skipped,
    Missing,
}

impl MoveOutcome {
    #[inline]
    pub const fn record(&self) -> Option<&MoveRecord> {
        match self {
            Self::Moved(record) => Some(record),
            Self::Skipped | Self::Missing => None,
        }
    }

    #[inline]
    pub const fn moved(&self) -> bool {
        matches!(self, Self::Moved(_))
    }

    #[inline]
    pub const fn section_changed(&self) -> bool {
        match self {
            Self::Moved(record) => record.section_changed(),
            Self::Skipped | Self::Missing => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MoveGate {
    cause: MoverType,
    requested: Vec3,
    resolved: Vec3,
    bounds: Option<Aabb>,
    skipped: bool,
    overridden: bool,
}

impl MoveGate {
    pub const fn arm(cause: MoverType, requested: Vec3) -> Self {
        Self {
            cause,
            requested,
            resolved: requested,
            bounds: None,
            skipped: false,
            overridden: false,
        }
    }

    pub fn from_world(gate: &WorldMoveGate, resolved: Vec3, bounds: Option<Aabb>) -> Self {
        let skipped = gate.skipped() || !Self::is_finite(resolved);
        Self {
            cause: gate.cause(),
            requested: gate.delta(),
            resolved: if skipped { Vec3::ZERO } else { resolved },
            bounds,
            skipped,
            overridden: gate.overridden(),
        }
    }

    pub fn resolve(&mut self, resolved: Vec3, bounds: Option<Aabb>) {
        if !Self::is_finite(resolved) {
            self.skipped = true;
            self.resolved = Vec3::ZERO;
            return;
        }
        self.resolved = resolved;
        self.bounds = bounds;
    }

    pub fn override_delta(&mut self, replacement: Vec3) {
        if Self::is_finite(replacement) {
            self.overridden = replacement != self.requested;
            self.resolved = replacement;
        }
    }

    pub fn skip(&mut self) {
        self.skipped = true;
        self.overridden = true;
        self.resolved = Vec3::ZERO;
    }

    #[inline]
    pub const fn cause(&self) -> MoverType {
        self.cause
    }

    #[inline]
    pub const fn requested(&self) -> Vec3 {
        self.requested
    }

    #[inline]
    pub const fn resolved(&self) -> Vec3 {
        self.resolved
    }

    #[inline]
    pub const fn bounds(&self) -> Option<Aabb> {
        self.bounds
    }

    #[inline]
    pub const fn skipped(&self) -> bool {
        self.skipped
    }

    #[inline]
    pub const fn overridden(&self) -> bool {
        self.overridden
    }

    #[inline]
    pub fn is_finite(v: Vec3) -> bool {
        v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
    }
}
