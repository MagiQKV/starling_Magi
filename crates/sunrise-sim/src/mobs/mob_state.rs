use super::living::Fluids;
use crate::store::base::BaseFlags;
use sunrise_core::position::BlockPos;
use sunrise_world::ground_support::GroundState;

/// The mob's ground support beyond `BaseFlags::ON_GROUND`, which stays canonical on the base.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MobGround {
    pub horizontal_collision: bool,
    pub on_ground_no_blocks: bool,
    pub supporting_block: Option<BlockPos>,
}

impl MobGround {
    /// The shared `GroundState` view, with `on_ground` read from the base flags.
    pub fn with_flags(self, flags: BaseFlags) -> GroundState {
        GroundState {
            on_ground: flags.contains(BaseFlags::ON_GROUND),
            horizontal_collision: self.horizontal_collision,
            on_ground_no_blocks: self.on_ground_no_blocks,
            supporting_block: self.supporting_block,
        }
    }

    /// Writes `on_ground` into the base flags and keeps the rest.
    pub fn store(ground: GroundState, flags: &mut BaseFlags) -> Self {
        flags.set(BaseFlags::ON_GROUND, ground.on_ground);
        Self {
            horizontal_collision: ground.horizontal_collision,
            on_ground_no_blocks: ground.on_ground_no_blocks,
            supporting_block: ground.supporting_block,
        }
    }
}

/// The mob's fluid contact beyond `BaseFlags::IN_WATER`/`IN_LAVA`, which stay canonical on the base.
#[derive(Clone, Copy, Debug, Default)]
pub struct MobFluids {
    /// The boat whose fluid interaction box last seated this passenger.
    pub boat: Option<(u32, crate::motion::RiddenBoat)>,
    pub water: f64,
    pub lava: f64,
    pub eye_in_water: bool,
    pub eye_in_lava: bool,
}

impl MobFluids {
    /// Writes `in_water`/`in_lava` into the base flags and keeps the rest.
    pub fn store(fluids: Fluids, flags: &mut BaseFlags) -> Self {
        flags.set(BaseFlags::IN_WATER, fluids.in_water);
        flags.set(BaseFlags::IN_LAVA, fluids.in_lava);
        Self {
            boat: fluids.boat,
            water: fluids.water,
            lava: fluids.lava,
            eye_in_water: fluids.eye_in_water,
            eye_in_lava: fluids.eye_in_lava,
        }
    }
}
