//! Loop handling for animations, matching GeckoLib 26.3's `LoopType`.

/// Post-play loop behaviour for an animation stage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mod_api::Wire)]
pub enum LoopType {
    /// Defer to the loop type defined in the `.animation.json` file.
    #[default]
    Default,
    /// Play once and stop (or advance to the next stage).
    PlayOnce,
    /// Play once and hold on the final frame until externally stopped.
    HoldOnLastFrame,
    /// Repeat continuously until externally stopped.
    Loop,
}

impl LoopType {
    /// Parse a loop type string from Bedrock/GeckoLib animation JSON or wire names.
    pub fn from_name(name: &str) -> Self {
        match name.to_ascii_lowercase().as_str() {
            "default" => Self::Default,
            "hold_on_last_frame" => Self::HoldOnLastFrame,
            "loop" | "true" => Self::Loop,
            _ => Self::PlayOnce,
        }
    }

    /// Canonical string identifier matching GeckoLib's `LoopType.getId()`.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::PlayOnce => "play_once",
            Self::HoldOnLastFrame => "hold_on_last_frame",
            Self::Loop => "loop",
        }
    }
}
