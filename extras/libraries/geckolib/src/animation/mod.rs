//! GeckoLib animation runtime: easings, loop types, `RawAnimation`, `AnimationController`,
//! `AnimationProcessor`, and per-frame state snapshots.

pub mod controller;
pub mod easing;
pub mod loop_type;
pub mod play_state;
pub mod processor;
pub mod raw_animation;
pub mod state;

pub use controller::{AnimationController, AnimationTest};
pub use easing::EasingType;
pub use loop_type::LoopType;
pub use play_state::PlayState;
pub use processor::AnimationProcessor;
pub use raw_animation::{RawAnimation, Stage};
pub use state::{AnimationPoint, AnimationTimeline, BoneSnapshot, BoneSnapshots, ControllerState};
