//! Animation runtime state types: `BoneSnapshot`, `BoneSnapshots`, `AnimationPoint`,
//! `AnimationTimeline`, `ControllerState`, and `KeyFrameEvent`.

use super::easing::EasingType;
use super::loop_type::LoopType;
use super::raw_animation::RawAnimation;
use crate::cache::animation::{Animation, BoneAnimation, Keyframe, KeyframeStack};
use crate::cache::model::BakedGeoModel;
use glam::Vec3;
use std::collections::HashMap;
use std::sync::Arc;

/// Floating-point equality tolerance matching GeckoLib `MiscUtil.areFloatsEqual`.
pub const FLOAT_EPSILON: f64 = 1.0e-5;

/// Per-frame posed transform for a single bone (scale, rotation in radians, translation in model
/// units, plus visibility flags).
#[derive(Clone, Debug, PartialEq)]
pub struct BoneSnapshot {
    pub bone_name: Arc<str>,
    pub scale: Vec3,
    pub rotation: Vec3,
    pub translation: Vec3,
    pub hidden: bool,
    pub children_hidden: bool,
}

impl BoneSnapshot {
    /// Rest snapshot for a bone (identity scale, zero animation offset).
    pub fn rest(bone_name: impl Into<Arc<str>>) -> Self {
        Self {
            bone_name: bone_name.into(),
            scale: Vec3::ONE,
            rotation: Vec3::ZERO,
            translation: Vec3::ZERO,
            hidden: false,
            children_hidden: false,
        }
    }
}

/// Collection of per-bone snapshots for one render pass, backed by a flat `Vec` sharing the
/// model's `bone_indices` table (zero `HashMap` or `String` allocations per frame).
#[derive(Clone, Debug, Default)]
pub struct BoneSnapshots {
    snapshots: Vec<BoneSnapshot>,
    indices: Arc<HashMap<String, usize>>,
}

impl BoneSnapshots {
    /// Initialize rest snapshots for every bone in `model`.
    pub fn from_model(model: &BakedGeoModel) -> Self {
        let snapshots = model
            .bones
            .iter()
            .map(|bone| BoneSnapshot::rest(Arc::clone(&bone.name)))
            .collect();
        Self {
            snapshots,
            indices: Arc::clone(&model.bone_indices),
        }
    }

    /// Look up a bone snapshot by its flat bone index in O(1).
    pub fn get_index(&self, idx: usize) -> Option<&BoneSnapshot> {
        self.snapshots.get(idx)
    }

    pub fn get(&self, name: &str) -> Option<&BoneSnapshot> {
        let idx = *self.indices.get(name)?;
        self.snapshots.get(idx)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut BoneSnapshot> {
        let idx = *self.indices.get(name)?;
        self.snapshots.get_mut(idx)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &BoneSnapshot)> {
        self.snapshots.iter().map(|s| (&*s.bone_name, s))
    }
}

/// Transform channel selector (`Scale`, `Rotation`, `Translation`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transform {
    Scale = 0,
    Rotation = 1,
    Translation = 2,
}

impl Transform {
    pub const fn default_value(self) -> f32 {
        match self {
            Self::Scale => 1.0,
            Self::Rotation | Self::Translation => 0.0,
        }
    }

    pub fn stack(self, bone: &BoneAnimation) -> &KeyframeStack {
        match self {
            Self::Scale => &bone.scale,
            Self::Rotation => &bone.rotation,
            Self::Translation => &bone.position,
        }
    }
}

/// Axis selector (`X`, `Y`, `Z`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    X = 0,
    Y = 1,
    Z = 2,
}

impl Axis {
    pub fn keyframes(self, stack: &KeyframeStack) -> &[Keyframe] {
        match self {
            Self::X => &stack.x,
            Self::Y => &stack.y,
            Self::Z => &stack.z,
        }
    }
}

const NO_KEYFRAME: i32 = -2;
const BEFORE_FIRST_KEYFRAME: i32 = -1;

/// Point in time along a single baked [`Animation`], caching keyframe indices per bone/transform/axis.
#[derive(Clone, Debug)]
pub struct AnimationPoint {
    pub animation: Arc<Animation>,
    pub easing_override: Option<EasingType>,
    pub loop_type: LoopType,
    pub anim_time: f64,
    /// `[bone_index][transform][axis]` keyframe index.
    points: Vec<[[i32; 3]; 3]>,
}

/// Safe non-negative clamp matching Java `Mth.clamp(t, 0, max)`: never panics when `max < 0` or NaN.
#[inline]
pub(crate) fn clamp_non_negative(value: f64, max: f64) -> f64 {
    let hi = if max.is_nan() || max < 0.0 { 0.0 } else { max };
    if value < 0.0 {
        0.0
    } else if value > hi {
        hi
    } else {
        value
    }
}

impl AnimationPoint {
    /// Construct a fresh [`AnimationPoint`] at `anim_time` seconds.
    pub fn create(
        animation: Arc<Animation>,
        easing_override: Option<EasingType>,
        loop_type: LoopType,
        anim_time: f64,
    ) -> Self {
        let anim_time = clamp_non_negative(anim_time, animation.length);
        let mut points = vec![[[0i32; 3]; 3]; animation.bone_animations.len()];
        for (i, bone) in animation.bone_animations.iter().enumerate() {
            find_bone_points(bone, &mut points[i], anim_time, false);
        }
        Self {
            animation,
            easing_override,
            loop_type,
            anim_time,
            points,
        }
    }

    /// Advance or rewind this [`AnimationPoint`] to `new_time` seconds.
    pub fn create_next(&self, new_time: f64, easing_override: Option<EasingType>) -> Self {
        if (new_time - self.anim_time).abs() < FLOAT_EPSILON {
            return Self {
                animation: Arc::clone(&self.animation),
                easing_override,
                loop_type: self.loop_type,
                anim_time: self.anim_time,
                points: self.points.clone(),
            };
        }
        let clamped = clamp_non_negative(new_time, self.animation.length);
        let reverse = clamped < self.anim_time;
        let mut points = self.points.clone();
        for (i, bone) in self.animation.bone_animations.iter().enumerate() {
            find_bone_points(bone, &mut points[i], clamped, reverse);
        }
        Self {
            animation: Arc::clone(&self.animation),
            easing_override,
            loop_type: self.loop_type,
            anim_time: clamped,
            points,
        }
    }

    /// Whether `anim_time` has reached `animation.length`.
    pub fn has_finished(&self) -> bool {
        (self.anim_time - self.animation.length).abs() < FLOAT_EPSILON
    }

    /// Find the bone animation index by bone name.
    pub fn find_bone_index(&self, bone_name: &str) -> Option<usize> {
        self.animation
            .bone_animations
            .iter()
            .position(|b| b.bone_name == bone_name)
    }

    /// Return the current keyframe for `(bone_idx, transform, axis)`.
    pub fn current_keyframe(
        &self,
        bone_idx: usize,
        transform: Transform,
        axis: Axis,
    ) -> Option<&Keyframe> {
        let kfs = axis.keyframes(transform.stack(&self.animation.bone_animations[bone_idx]));
        let idx = self.points[bone_idx][transform as usize][axis as usize];
        if kfs.is_empty() || idx == NO_KEYFRAME {
            return None;
        }
        let clamped = idx.clamp(0, (kfs.len() - 1) as i32) as usize;
        Some(&kfs[clamped])
    }

    /// Return `(from_keyframe, to_keyframe)` for `(bone_idx, transform, axis)`.
    pub fn current_and_next_keyframe(
        &self,
        bone_idx: usize,
        transform: Transform,
        axis: Axis,
    ) -> Option<(&Keyframe, &Keyframe)> {
        let kfs = axis.keyframes(transform.stack(&self.animation.bone_animations[bone_idx]));
        let idx = self.points[bone_idx][transform as usize][axis as usize];
        if kfs.is_empty() || idx == NO_KEYFRAME {
            return None;
        }
        if idx < 0 {
            return Some((&kfs[0], &kfs[0]));
        }
        let last = kfs.len() - 1;
        let cur = (idx as usize).min(last);
        let next = (cur + 1).min(last);
        Some((&kfs[cur], &kfs[next]))
    }
}

fn find_bone_points(bone: &BoneAnimation, out: &mut [[i32; 3]; 3], anim_time: f64, reverse: bool) {
    find_stack_points(
        &bone.scale,
        &mut out[Transform::Scale as usize],
        anim_time,
        reverse,
    );
    find_stack_points(
        &bone.rotation,
        &mut out[Transform::Rotation as usize],
        anim_time,
        reverse,
    );
    find_stack_points(
        &bone.position,
        &mut out[Transform::Translation as usize],
        anim_time,
        reverse,
    );
}

fn find_stack_points(stack: &KeyframeStack, out: &mut [i32; 3], anim_time: f64, reverse: bool) {
    let find = if reverse {
        find_kf_reverse
    } else {
        find_kf_forward
    };
    out[0] = find(&stack.x, anim_time, out[0]);
    out[1] = find(&stack.y, anim_time, out[1]);
    out[2] = find(&stack.z, anim_time, out[2]);
}

fn find_kf_forward(kfs: &[Keyframe], anim_time: f64, start: i32) -> i32 {
    if kfs.is_empty() {
        return NO_KEYFRAME;
    }
    if kfs[0].start_time > anim_time {
        return BEFORE_FIRST_KEYFRAME;
    }
    let from = start.max(0) as usize;
    for i in from..kfs.len() {
        if i + 1 < kfs.len() && kfs[i + 1].start_time >= anim_time {
            return i as i32;
        }
    }
    (kfs.len() - 1) as i32
}

fn find_kf_reverse(kfs: &[Keyframe], anim_time: f64, start: i32) -> i32 {
    if kfs.is_empty() {
        return NO_KEYFRAME;
    }
    let from = start.clamp(0, (kfs.len() - 1) as i32) as usize;
    for i in (0..=from).rev() {
        if kfs[i].start_time <= anim_time {
            return i as i32;
        }
    }
    BEFORE_FIRST_KEYFRAME
}

/// A single stage inside an [`AnimationTimeline`] (either an animation or a transition).
#[derive(Clone, Debug)]
pub struct TimelineStage {
    pub start_time: f64,
    pub end_time: f64,
    pub is_transition: bool,
    pub animation: Arc<Animation>,
    pub loop_type: LoopType,
}

/// Compiled timeline of interleaved transition and animation stages for a [`RawAnimation`].
#[derive(Clone, Debug)]
pub struct AnimationTimeline {
    pub stages: Vec<TimelineStage>,
}

impl AnimationTimeline {
    /// Build a timeline from a [`RawAnimation`] using a lookup closure for animation names.
    pub fn create<F>(raw: &RawAnimation, transition_ticks: i32, mut resolve: F) -> Option<Self>
    where
        F: FnMut(&str) -> Option<Arc<Animation>>,
    {
        let transition_time = (transition_ticks.max(0) as f64) / 20.0;
        let mut stages = Vec::with_capacity(raw.stage_count() * 2 + 1);
        let mut current = 0.0;

        for stage in raw.stages() {
            let anim = if stage.is_wait() {
                Some(Animation::wait((stage.wait_ticks as f64) / 20.0))
            } else {
                resolve(&stage.animation_name)
            };
            if let Some(anim) = anim {
                if transition_time > 0.0 {
                    stages.push(TimelineStage {
                        start_time: current,
                        end_time: current + transition_time,
                        is_transition: true,
                        animation: Arc::clone(&anim),
                        loop_type: LoopType::PlayOnce,
                    });
                    current += transition_time;
                }
                let len = anim.length;
                stages.push(TimelineStage {
                    start_time: current,
                    end_time: current + len,
                    is_transition: false,
                    animation: anim,
                    loop_type: stage.loop_type,
                });
                current += len;
            }
        }

        if stages.is_empty() {
            return None;
        }

        if transition_time > 0.0 {
            let last_anim = Arc::clone(&stages.last().unwrap().animation);
            stages.push(TimelineStage {
                start_time: current,
                end_time: current + transition_time,
                is_transition: true,
                animation: last_anim,
                loop_type: LoopType::PlayOnce,
            });
        }

        Some(Self { stages })
    }

    pub fn last_animation_end_time(&self) -> f64 {
        let last = self.stages.last().unwrap();
        if last.is_transition {
            last.start_time
        } else {
            last.end_time
        }
    }

    pub fn total_time(&self) -> f64 {
        self.stages.last().unwrap().end_time
    }

    pub fn stage_index(&self, time: f64) -> usize {
        for (i, s) in self.stages.iter().enumerate() {
            if time < s.end_time {
                return i;
            }
        }
        self.stages.len() - 1
    }

    pub fn stage(&self, time: f64) -> &TimelineStage {
        &self.stages[self.stage_index(time)]
    }

    pub fn transition_ticks(&self) -> i32 {
        if self.stages[0].is_transition {
            (self.stages[0].end_time * 20.0).ceil() as i32
        } else {
            0
        }
    }

    pub fn transition_time(&self, time: f64) -> f64 {
        let s = self.stage(time);
        if s.is_transition {
            time - s.start_time
        } else {
            -1.0
        }
    }

    pub fn animation_stage(&self, time: f64) -> &TimelineStage {
        let idx = self.stage_index(time);
        let s = &self.stages[idx];
        if !s.is_transition {
            return s;
        }
        if idx + 1 >= self.stages.len() {
            &self.stages[idx - 1]
        } else {
            &self.stages[idx + 1]
        }
    }

    pub fn create_animation_point(
        &self,
        time: f64,
        existing: Option<&AnimationPoint>,
        easing_override: Option<EasingType>,
    ) -> AnimationPoint {
        let idx = self.stage_index(time);
        let mut stage = &self.stages[idx];
        let mut local_time = time - stage.start_time;

        if stage.is_transition {
            let is_reset = idx + 1 >= self.stages.len();
            stage = &self.stages[if is_reset { idx - 1 } else { idx + 1 }];
            local_time = if is_reset {
                stage.animation.length
            } else {
                0.0
            };
        }

        if let Some(prev) = existing
            && Arc::ptr_eq(&prev.animation, &stage.animation)
            && local_time * 2.0 >= prev.anim_time
        {
            return prev.create_next(local_time, easing_override);
        }

        AnimationPoint::create(
            Arc::clone(&stage.animation),
            easing_override,
            stage.loop_type,
            local_time,
        )
    }

    /// Collect keyframe markers fired between `from_time` and `to_time`.
    pub fn collect_markers_between<M, F>(&self, from_time: f64, to_time: f64, extract: F) -> Vec<M>
    where
        M: Clone,
        F: Fn(&Animation) -> Vec<(f64, M)>,
    {
        let min_t = from_time.min(to_time);
        let max_t = from_time.max(to_time);
        let mut out = Vec::new();
        for stage in &self.stages {
            if stage.start_time > max_t {
                break;
            }
            if stage.end_time > min_t
                && !stage.is_transition
                && !stage.animation.keyframe_markers.is_empty()
            {
                let anim_from = (min_t - stage.start_time).max(0.0);
                let anim_to = (max_t - stage.start_time).min(stage.animation.length);
                for (t, marker) in extract(&stage.animation) {
                    if t > anim_to {
                        break;
                    }
                    if t > anim_from || anim_from == 0.0 {
                        out.push(marker);
                    }
                }
            }
        }
        if to_time < from_time {
            out.reverse();
        }
        out
    }
}

/// Extracted per-frame snapshot of one [`AnimationController`] ready for bone posing.
#[derive(Clone, Debug)]
pub struct ControllerState {
    pub animation_point: AnimationPoint,
    pub prev_animation_point: Option<AnimationPoint>,
    /// Seconds elapsed in the current transition, or `< 0.0` if not transitioning.
    pub transition_time: f64,
    pub transition_ticks: i32,
    pub additive: bool,
    pub easing_override: Option<EasingType>,
    pub query_values: HashMap<String, f64>,
}
