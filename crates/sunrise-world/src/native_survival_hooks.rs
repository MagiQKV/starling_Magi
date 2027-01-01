//! Callbacks for the survival Parts (`can_survive`, `can_sustain_plant`, `may_place_on`) while a region generates on worker threads.
use crate::{
    block_support::SupportType,
    fluid::{FluidKind, FluidState},
    registry::{BlockRegistry, BlockStateId},
};
use std::sync::OnceLock;
use sunrise_core::{
    geometry::{Direction, VoxelShape},
    level_key::LevelKey,
};

/// What a survival Part reads of the generating region; reads only, no writes and no feature random.
pub trait SurvivalRead {
    /// The registry the region's states belong to.
    fn registry(&self) -> &'static BlockRegistry;
    /// The level the region belongs to; None where the generator does not know it.
    fn level_key(&self) -> Option<LevelKey>;
    /// The block at `pos`: void air outside the build height, None outside the region.
    fn block_state(&self, pos: [i32; 3]) -> Option<BlockStateId>;
    /// The fluid at `pos`, None outside the region.
    fn fluid_state(&self, pos: [i32; 3]) -> Option<FluidState>;
    /// Whether the fluid tag `tag` (`minecraft:water`) has `fluid`.
    fn fluid_in_tag(&self, tag: &str, fluid: FluidKind) -> bool;
    /// Whether `pos` is in the region and inside the build height.
    fn is_loaded(&self, pos: [i32; 3]) -> bool;
    /// The inclusive minimum and exclusive maximum build height.
    fn build_height(&self) -> (i32, i32);
    /// `BlockState.isFaceSturdy` of the block at `pos`; None where it cannot be read.
    fn face_sturdy(&self, pos: [i32; 3], face: Direction, support: SupportType) -> Option<bool>;
    /// The collision shape of the block at `pos`; None where it cannot be read.
    fn collision_shape(&self, pos: [i32; 3]) -> Option<VoxelShape>;
}

/// What the Parts asked one survival question decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurvivalAnswer {
    /// No Part answered: the next rule does.
    Unanswered,
    /// A Part's answer, in place of the rule's.
    Answer(bool),
    /// A disabled mod's rule: the block stays where it is, and a new placement is refused.
    Inert,
}

/// Which survival hooks at least one published Part subscribes to in the active generation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SurvivalHookMask(u8);

impl SurvivalHookMask {
    pub const NONE: Self = Self(0);
    pub const CAN_SURVIVE: Self = Self(1 << 0);
    pub const CAN_SUSTAIN_PLANT: Self = Self(1 << 1);
    pub const MAY_PLACE_ON: Self = Self(1 << 2);
    pub const ALL: Self =
        Self(Self::CAN_SURVIVE.0 | Self::CAN_SUSTAIN_PLANT.0 | Self::MAY_PLACE_ON.0);

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

/// Asks the Parts of a soil block about a plant `state` on `ground`'s `facing` side at `ground_pos`.
pub type SoilQuestion =
    fn(&dyn SurvivalRead, BlockStateId, BlockStateId, [i32; 3], Direction) -> SurvivalAnswer;

/// Asks the Parts of a plant block about standing on `ground` at `ground_pos`.
pub type GroundQuestion =
    fn(&dyn SurvivalRead, BlockStateId, BlockStateId, [i32; 3]) -> SurvivalAnswer;

/// Survival questions of world generation, installed before any world opens.
#[derive(Clone, Copy)]
pub struct NativeSurvivalHooks {
    /// Which survival hooks at least one Part of the active generation answers.
    pub listened: fn() -> SurvivalHookMask,
    /// `can_survive`: the candidate state, which need not be in the region yet, at a position.
    pub can_survive: fn(&dyn SurvivalRead, BlockStateId, [i32; 3]) -> SurvivalAnswer,
    /// `can_sustain_plant`: the soil's answer.
    pub can_sustain_plant: SoilQuestion,
    /// `may_place_on`: the plant's answer, after the soil left the decision to it.
    pub may_place_on: GroundQuestion,
}

static HOOKS: OnceLock<NativeSurvivalHooks> = OnceLock::new();

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// The hooks a test installs on its own thread, in place of the process-wide ones.
    static TEST_HOOKS: std::cell::Cell<Option<NativeSurvivalHooks>> =
        const { std::cell::Cell::new(None) };
}

/// Install the process-wide callbacks once; a second installation keeps the first.
pub fn install(hooks: NativeSurvivalHooks) -> Result<(), NativeSurvivalHooks> {
    HOOKS.set(hooks)
}

/// Run `with` while this thread asks a test's own `hooks`.
#[cfg(any(test, feature = "test-support"))]
pub fn with_test_hooks<T>(hooks: NativeSurvivalHooks, with: impl FnOnce() -> T) -> T {
    struct Restore(Option<NativeSurvivalHooks>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_HOOKS.set(self.0);
        }
    }
    let _restore = Restore(TEST_HOOKS.replace(Some(hooks)));
    with()
}

/// The hooks and subscribed mask to ask, or None while no Part answers a survival question.
#[inline]
pub(crate) fn listening() -> Option<(NativeSurvivalHooks, SurvivalHookMask)> {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(hooks) = TEST_HOOKS.get() {
        let mask = (hooks.listened)();
        return (!mask.is_empty()).then_some((hooks, mask));
    }
    let hooks = *HOOKS.get()?;
    let mask = (hooks.listened)();
    (!mask.is_empty()).then_some((hooks, mask))
}
