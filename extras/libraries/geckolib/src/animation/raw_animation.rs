//! Builder for chained animations, matching GeckoLib 26.3's `RawAnimation`.

use super::loop_type::LoopType;

/// Sentinel animation name for `RawAnimation::then_wait`.
pub const WAIT_ANIMATION_NAME: &str = "internal.wait";

/// A single stage inside a [`RawAnimation`] chain.
#[derive(Clone, Debug, PartialEq, Eq, Hash, mod_api::Wire)]
pub struct Stage {
    /// Animation name as defined in the `.animation.json` file (or [`WAIT_ANIMATION_NAME`]).
    pub animation_name: String,
    /// Loop policy for this stage (`LoopType::Default` defers to the JSON definition).
    pub loop_type: LoopType,
    /// Wait duration in ticks for `then_wait` stages (0 otherwise).
    pub wait_ticks: i32,
}

impl Stage {
    /// Create a normal animation stage.
    pub fn new(animation_name: impl Into<String>, loop_type: LoopType) -> Self {
        Self {
            animation_name: animation_name.into(),
            loop_type,
            wait_ticks: 0,
        }
    }

    /// Create a wait stage of `ticks` ticks (negative values clamp to `0`).
    pub fn wait(ticks: i32) -> Self {
        Self {
            animation_name: WAIT_ANIMATION_NAME.to_owned(),
            loop_type: LoopType::PlayOnce,
            wait_ticks: ticks.max(0),
        }
    }

    /// Whether this stage is a wait stage.
    pub fn is_wait(&self) -> bool {
        self.animation_name == WAIT_ANIMATION_NAME
    }
}

/// A builder for a sequence of named animations to play on an `AnimationController`.
///
/// Example:
/// ```ignore
/// let anim = RawAnimation::begin()
///     .then_play("action.open_box")
///     .then_loop("state.stay_open");
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, mod_api::Wire)]
pub struct RawAnimation {
    stages: Vec<Stage>,
}

impl RawAnimation {
    /// Start a new empty `RawAnimation` chain.
    pub fn begin() -> Self {
        Self::default()
    }

    /// Append an animation using its JSON-defined loop type (`LoopType::Default`).
    pub fn then_play(mut self, animation_name: impl Into<String>) -> Self {
        self.stages
            .push(Stage::new(animation_name, LoopType::Default));
        self
    }

    /// Append an animation that loops continuously.
    pub fn then_loop(mut self, animation_name: impl Into<String>) -> Self {
        self.stages.push(Stage::new(animation_name, LoopType::Loop));
        self
    }

    /// Append a wait stage of `ticks` ticks.
    pub fn then_wait(mut self, ticks: i32) -> Self {
        self.stages.push(Stage::wait(ticks));
        self
    }

    /// Append an animation that holds its final frame when finished.
    pub fn then_play_and_hold(mut self, animation_name: impl Into<String>) -> Self {
        self.stages
            .push(Stage::new(animation_name, LoopType::HoldOnLastFrame));
        self
    }

    /// Append `animation_name` repeated `play_count` times.
    pub fn then_play_x_times(mut self, animation_name: &str, play_count: usize) -> Self {
        for i in 0..play_count {
            let loop_type = if i + 1 == play_count {
                LoopType::Default
            } else {
                LoopType::PlayOnce
            };
            self.stages.push(Stage::new(animation_name, loop_type));
        }
        self
    }

    /// Append an animation with an explicit [`LoopType`].
    pub fn then(mut self, animation_name: impl Into<String>, loop_type: LoopType) -> Self {
        self.stages.push(Stage::new(animation_name, loop_type));
        self
    }

    /// The ordered stages in this animation chain.
    pub fn stages(&self) -> &[Stage] {
        &self.stages
    }

    /// Number of stages in this chain.
    pub fn stage_count(&self) -> usize {
        self.stages.len()
    }
}
