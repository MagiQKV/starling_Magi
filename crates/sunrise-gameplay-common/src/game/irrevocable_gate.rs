#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// An open frame, an unsealed commit or a level pin overlaps the operation's footprint.
    Unsettled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LevelInstance(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PlayerSlot(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WindowSlot(pub u64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SharedResources(u8);

impl SharedResources {
    pub const NONE: Self = Self(0);
    pub const RAND_SEQUENCES: Self = Self(1);
    pub const BOARD: Self = Self(2);
    pub const SNAPSHOT_JOURNALS: Self = Self(4);
    pub const NEW_MAPS: Self = Self(8);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
}

/// The footprint of one irrevocable operation: what its effects can couple with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Affects {
    pub levels: Vec<LevelInstance>,
    pub players: Vec<PlayerSlot>,
    pub windows: Vec<WindowSlot>,
    pub shared: SharedResources,
}

/// The settlement state the gate reads; the transaction runtime implements it over its frames and commits.
pub trait SettlementProbe {
    /// An open frame (active or suspended) holds before-images inside `affects`.
    fn open_frame_overlaps(&self, affects: &Affects) -> bool;
    /// A commit that has not sealed still holds tentative state inside `affects`.
    fn unsealed_commit_overlaps(&self, affects: &Affects) -> bool;
    /// A level pin on `level` blocks settling it.
    fn pin_blocks_settlement(&self, level: LevelInstance) -> bool;
}

fn settled<P: SettlementProbe>(probe: &P, affects: &Affects) -> Result<(), Refusal> {
    let pinned = affects
        .levels
        .iter()
        .any(|level| probe.pin_blocks_settlement(*level));
    if pinned || probe.open_frame_overlaps(affects) || probe.unsealed_commit_overlaps(affects) {
        return Err(Refusal::Unsettled);
    }
    Ok(())
}

/// Proof that the footprint was settled at admission; `revalidate` re-checks it at every callback gap.
pub struct GateToken<P: SettlementProbe> {
    affects: Affects,
    recompute: fn(&P) -> Affects,
}

impl<P: SettlementProbe> GateToken<P> {
    pub fn affects(&self) -> &Affects {
        &self.affects
    }

    /// Recomputes the footprint now and refuses with no effect done if it no longer settles.
    pub fn revalidate(&mut self, probe: &P) -> Result<(), Refusal> {
        let fresh = (self.recompute)(probe);
        settled(probe, &fresh)?;
        self.affects = fresh;
        Ok(())
    }
}

pub struct IrrevocableGate;

impl IrrevocableGate {
    /// Computes the footprint, checks it, then recomputes and checks again before handing out a token.
    pub fn admit<P: SettlementProbe>(
        probe: &P,
        affects: fn(&P) -> Affects,
    ) -> Result<GateToken<P>, Refusal> {
        let first = affects(probe);
        settled(probe, &first)?;
        let second = affects(probe);
        settled(probe, &second)?;
        Ok(GateToken {
            affects: second,
            recompute: affects,
        })
    }
}
