//! Baked Bedrock animation types matching GeckoLib 26.3 (`BakedAnimations`, `Animation`,
//! `BoneAnimation`, `Keyframe`, `KeyframeStack`, `KeyframeMarkers`).

use crate::animation::easing::EasingType;
use crate::animation::loop_type::LoopType;
use crate::math::MathValue;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

/// A single axis keyframe in a [`KeyframeStack`].
#[derive(Clone, Debug)]
pub struct Keyframe {
    /// Timestamp of this keyframe in seconds.
    pub start_time: f64,
    /// Duration from the previous keyframe to this one in seconds.
    pub length: f64,
    /// Value at the start of the interval (previous keyframe's end value, or this keyframe's value).
    pub start_value: MathValue,
    /// Value at the end of the interval (this keyframe's value).
    pub end_value: MathValue,
    /// Easing curve used to interpolate into this keyframe.
    pub easing_type: EasingType,
    /// Optional easing arguments (or `[p0, p3]` control points for `CatmullRom`).
    pub easing_args: Vec<MathValue>,
}

/// Per-axis keyframe arrays (`x`, `y`, `z`) for one transform track (position, rotation, or scale).
#[derive(Clone, Debug, Default)]
pub struct KeyframeStack {
    pub x: Vec<Keyframe>,
    pub y: Vec<Keyframe>,
    pub z: Vec<Keyframe>,
}

impl KeyframeStack {
    /// Whether all three axes have no keyframes.
    pub fn is_empty(&self) -> bool {
        self.x.is_empty() && self.y.is_empty() && self.z.is_empty()
    }
}

/// All keyframe tracks for one bone in an [`Animation`].
#[derive(Clone, Debug)]
pub struct BoneAnimation {
    pub bone_name: String,
    pub rotation: KeyframeStack,
    pub position: KeyframeStack,
    pub scale: KeyframeStack,
}

/// Sound effect marker at a timestamp in seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct SoundKeyframeData {
    pub time: f64,
    pub sound: String,
}

/// Particle effect marker at a timestamp in seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct ParticleKeyframeData {
    pub time: f64,
    pub effect: String,
    pub locator: Option<String>,
    pub script: Option<String>,
}

/// Custom instruction marker (`timeline`) at a timestamp in seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct CustomInstructionKeyframeData {
    pub time: f64,
    pub instructions: String,
}

/// Sorted keyframe event markers attached to an [`Animation`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KeyframeMarkers {
    pub sounds: Vec<SoundKeyframeData>,
    pub particles: Vec<ParticleKeyframeData>,
    pub custom_instructions: Vec<CustomInstructionKeyframeData>,
}

impl KeyframeMarkers {
    pub fn is_empty(&self) -> bool {
        self.sounds.is_empty() && self.particles.is_empty() && self.custom_instructions.is_empty()
    }
}

/// A single baked Bedrock animation.
#[derive(Clone, Debug)]
pub struct Animation {
    pub name: String,
    /// Length in seconds (`f64::MAX` for infinite/unspecified empty animations).
    pub length: f64,
    pub loop_type: LoopType,
    pub bone_animations: Vec<BoneAnimation>,
    pub keyframe_markers: KeyframeMarkers,
    /// All normalized Molang variable/query names referenced anywhere in this animation.
    pub used_variables: BTreeSet<String>,
}

impl Animation {
    /// Create a baked animation and collect all referenced Molang variables.
    pub fn new(
        name: String,
        length: f64,
        loop_type: LoopType,
        bone_animations: Vec<BoneAnimation>,
        keyframe_markers: KeyframeMarkers,
    ) -> Self {
        let mut used_variables = BTreeSet::new();
        for bone in &bone_animations {
            for stack in [&bone.rotation, &bone.position, &bone.scale] {
                for axis in [&stack.x, &stack.y, &stack.z] {
                    for kf in axis {
                        kf.start_value.collect_variables(&mut used_variables);
                        kf.end_value.collect_variables(&mut used_variables);
                        for arg in &kf.easing_args {
                            arg.collect_variables(&mut used_variables);
                        }
                    }
                }
            }
        }
        Self {
            name,
            length,
            loop_type,
            bone_animations,
            keyframe_markers,
            used_variables,
        }
    }

    /// Generate a blank wait animation of `length_seconds` seconds.
    pub fn wait(length_seconds: f64) -> Arc<Self> {
        Arc::new(Self {
            name: crate::animation::raw_animation::WAIT_ANIMATION_NAME.to_owned(),
            length: length_seconds,
            loop_type: LoopType::PlayOnce,
            bone_animations: Vec::new(),
            keyframe_markers: KeyframeMarkers::default(),
            used_variables: BTreeSet::new(),
        })
    }
}

/// Map of animation name -> baked [`Animation`] loaded from a `.animation.json` file.
#[derive(Clone, Debug, Default)]
pub struct BakedAnimations {
    pub animations: HashMap<String, Arc<Animation>>,
}

impl BakedAnimations {
    /// Look up an animation by name.
    pub fn get(&self, name: &str) -> Option<&Arc<Animation>> {
        self.animations.get(name)
    }
}
