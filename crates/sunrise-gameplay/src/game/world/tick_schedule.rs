use super::ordered_tick::Batch;
use super::{Result, ServerGame};
use std::collections::VecDeque;
use sunrise_sim::{join_seq::JoinSeq, mobs::Mob, tick_schedule::StandCut};

#[inline(always)]
pub(in crate::game) fn stand_cut_before_mob(
    stands: &VecDeque<JoinSeq>,
    mob: &Mob,
) -> Option<StandCut> {
    stands
        .front()
        .filter(|&&join| join < mob.core.join)
        .map(|_| StandCut {
            before: mob.core.join,
        })
}

#[inline(always)]
pub(in crate::game) fn drain_stand_cut(game: &mut ServerGame<'_>, cut: StandCut) -> Result<()> {
    game.tick_armor_stands_before(cut.before)
}

#[derive(Clone, Copy)]
pub(super) enum LegacyStep {
    PrepareLevel,
    Effects,
    PlayerUsing,
    PostprocessChunks,
    Blocks,
    DragonFight,
    MarkLanUpdates,
    EntityTickCutoff,
    SaveFrozenChunks,
    BeginOrderedTicks,
    Paintings,
    ItemFrames,
    ExplicitKnots,
    SummonedEyes,
    OrderedBefore(Batch),
    ArmorStands,
    Cushions,
    VehiclePortals,
    Boats,
    Carts,
    VehicleWatch,
    Thunder,
    Lecterns,
    MapsAndCompasses,
    Bolts,
    Fishing,
    Tridents,
    Rockets,
    OminousItemSpawners,
    HandleEntityPortals,
    Items,
    AfterItems,
    LoadEntitiesAndVehicle,
    Mobs,
    ContainerViewers,
    General,
    OrderedRemainder,
    Experience,
    ResolveEntityPortals,
    FlushEntityChanges,
    PublishLan,
    Sleep,
    End,
    OrderedLate,
    LateWindPushes,
    AdvanceOrderedLateCutoff,
    MovingPistons,
    BlockEntities,
    Sculk,
    BlockEntityServers,
    ClearPendingEntities,
    GameTests,
    PublishBossBars,
    LanNoteJoined,
}

pub(super) enum LegacyPhase {
    Always(&'static [LegacyStep]),
    Running(&'static [LegacyStep]),
    Frozen(&'static [LegacyStep]),
}

// Each cut or batch samples its membership only when reached.
pub(super) const LEGACY_LEVEL_SCHEDULE: &[LegacyPhase] = {
    use LegacyPhase::{Always, Frozen, Running};
    use LegacyStep::*;

    &[
        Always(&[PrepareLevel, Effects, PlayerUsing, PostprocessChunks]),
        Running(&[Blocks, DragonFight, MarkLanUpdates, EntityTickCutoff]),
        Frozen(&[SaveFrozenChunks]),
        Always(&[BeginOrderedTicks]),
        Running(&[
            Paintings,
            ItemFrames,
            ExplicitKnots,
            SummonedEyes,
            OrderedBefore(Batch::ArmorStands),
            ArmorStands,
            Cushions,
            VehiclePortals,
            OrderedBefore(Batch::Boats),
            Boats,
            OrderedBefore(Batch::Carts),
            Carts,
            VehicleWatch,
            Thunder,
            Lecterns,
            MapsAndCompasses,
            Bolts,
            OrderedBefore(Batch::Fishing),
            Fishing,
            OrderedBefore(Batch::Tridents),
            Tridents,
            OrderedBefore(Batch::Rockets),
            Rockets,
            OminousItemSpawners,
            HandleEntityPortals,
            OrderedBefore(Batch::Items),
            Items,
            AfterItems,
        ]),
        Always(&[LoadEntitiesAndVehicle]),
        Running(&[
            OrderedBefore(Batch::Mobs),
            Mobs,
            ContainerViewers,
            OrderedBefore(Batch::General),
            General,
            OrderedRemainder,
            Experience,
            ResolveEntityPortals,
        ]),
        Always(&[FlushEntityChanges, PublishLan, Sleep]),
        Running(&[End, OrderedLate, LateWindPushes]),
        Always(&[AdvanceOrderedLateCutoff]),
        Running(&[MovingPistons, BlockEntities, Sculk, BlockEntityServers]),
        Always(&[ClearPendingEntities]),
        Running(&[GameTests]),
        Always(&[PublishBossBars]),
        Running(&[LanNoteJoined]),
    ]
};
