use crate::store::occupant::ServerOccupant;

/// One walk of a level's tick list: the pass it stamps and whether the level runs normally.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TickRound {
    pub pass: u64,
    pub running: bool,
}

impl TickRound {
    pub const fn new(pass: u64, running: bool) -> Self {
        Self { pass, running }
    }
}

/// The level-wide work vanilla's mob tick leaves after the entity walk, in the order it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MobResidual {
    Attachments,
    EquipmentAttributes,
    Riders,
    StatCounters,
    Scoreboard,
    Bossbars,
    Border,
    BorderDamage,
    Advancements,
}

impl MobResidual {
    pub const ALL: [Self; 9] = [
        Self::Attachments,
        Self::EquipmentAttributes,
        Self::Riders,
        Self::StatCounters,
        Self::Scoreboard,
        Self::Bossbars,
        Self::Border,
        Self::BorderDamage,
        Self::Advancements,
    ];
}

/// One turn of the walk: the occupant, the vehicle turn it runs inside, and what a decision carries across a fire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnFrame<C, S = ()> {
    pub occupant: ServerOccupant,
    pub parent: Option<ServerOccupant>,
    pub seats: S,
    pub continuation: C,
}

/// A decision that crosses a hook fire: revalidated by exact actor and level before it applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Continuation<L, A, T> {
    pub level: L,
    pub actor: A,
    pub then: T,
}
