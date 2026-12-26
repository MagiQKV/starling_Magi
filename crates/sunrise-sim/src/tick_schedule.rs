use crate::join_seq::{JoinSeq, residency::Kind};
use mod_api::DimensionKey;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TurnToken {
    pub dimension: DimensionKey,
    pub kind: Kind,
    pub id: u32,
    pub join: JoinSeq,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PassSnapshot<M> {
    pub dimension: DimensionKey,
    pub born: JoinSeq,
    pub through: u32,
    pub announced: JoinSeq,
    pub membership: M,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnFrame<C, S = ()> {
    pub token: TurnToken,
    pub parent: Option<TurnToken>,
    pub seats: S,
    pub continuation: C,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StandCut {
    pub before: JoinSeq,
}
