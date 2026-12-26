//! Per-controller animation state machine matching GeckoLib 26.3's `AnimationController`.

use super::easing::EasingType;
use super::loop_type::LoopType;
use super::play_state::PlayState;
use super::raw_animation::RawAnimation;
use super::state::{AnimationPoint, AnimationTimeline, ControllerState, clamp_non_negative};
use crate::animatable::{DataTicket, GeoRenderState};
use crate::cache::animation::{
    Animation, CustomInstructionKeyframeData, ParticleKeyframeData, SoundKeyframeData,
};
use std::collections::HashMap;
use std::sync::Arc;

const NOT_TRIGGERED: f64 = -1.0;
const NOT_ANIMATING: f64 = -1.0;
const FINISHED_ANIMATING: f64 = -2.0;

/// Context passed into an [`AnimationController`]'s state predicate each frame.
pub struct AnimationTest<'a> {
    pub controller_name: &'a str,
    pub is_moving: bool,
    pub animatable_age: f64,
    pub partial_tick: f32,
    pub current_animation: Option<&'a RawAnimation>,
    pub is_playing_triggered: bool,
    pub has_finished: bool,
    /// Per-frame render state carrying typed [`DataTicket`]s (such as `IS_DEAD_OR_DYING` and
    /// `ENTITY_MODEL_DATA`) for the animatable being evaluated.
    pub render_state: &'a GeoRenderState,
    pending_animation: Option<RawAnimation>,
}

impl<'a> AnimationTest<'a> {
    /// Set the controller's animation and return [`PlayState::Continue`].
    pub fn set_and_continue(&mut self, animation: RawAnimation) -> PlayState {
        self.pending_animation = Some(animation);
        PlayState::Continue
    }

    /// Set the controller's animation without changing the return value.
    pub fn set_animation(&mut self, animation: RawAnimation) {
        self.pending_animation = Some(animation);
    }

    /// Whether the animatable is currently moving.
    pub fn is_moving(&self) -> bool {
        self.is_moving
    }

    /// Read a typed [`DataTicket`] value from this frame's [`GeoRenderState`].
    pub fn get_data<D: Send + Sync + 'static>(&self, ticket: DataTicket<D>) -> Option<&D> {
        self.render_state.get_data(ticket)
    }

    /// Access the animatable instance attached to this frame's [`GeoRenderState`].
    pub fn animatable<A: Send + Sync + 'static>(&self) -> Option<&A> {
        self.render_state.animatable::<A>()
    }
}

/// Callback deciding which animation should play on an [`AnimationController`].
pub type StateHandler = Box<dyn FnMut(&mut AnimationTest<'_>) -> PlayState + Send + Sync>;

/// Callback invoked when a sound/particle/custom keyframe marker is crossed.
pub type SoundKeyframeHandler = Box<dyn FnMut(&SoundKeyframeData, &GeoRenderState) + Send + Sync>;
pub type ParticleKeyframeHandler =
    Box<dyn FnMut(&ParticleKeyframeData, &GeoRenderState) + Send + Sync>;
pub type CustomKeyframeHandler =
    Box<dyn FnMut(&CustomInstructionKeyframeData, &GeoRenderState) + Send + Sync>;

/// Manages a single concurrent animation track for a `GeoAnimatable`.
pub struct AnimationController {
    name: String,
    state_handler: StateHandler,
    triggerable_animations: HashMap<String, RawAnimation>,
    sound_handler: Option<SoundKeyframeHandler>,
    particle_handler: Option<ParticleKeyframeHandler>,
    custom_handler: Option<CustomKeyframeHandler>,
    additive: bool,
    transition_ticks: i32,
    animation_speed: f64,
    handles_triggered: bool,
    easing_override: Option<EasingType>,

    timeline: Option<AnimationTimeline>,
    play_state: PlayState,
    current_raw: Option<RawAnimation>,
    transition_from: Option<AnimationPoint>,
    animation_point: Option<AnimationPoint>,
    timeline_time: f64,
    last_animatable_age: f64,
    triggered_anim_time: f64,
}

impl AnimationController {
    /// Create a new `AnimationController` with name, transition length (in ticks), and state handler.
    pub fn new<F>(name: impl Into<String>, transition_ticks: i32, state_handler: F) -> Self
    where
        F: FnMut(&mut AnimationTest<'_>) -> PlayState + Send + Sync + 'static,
    {
        Self {
            name: name.into(),
            state_handler: Box::new(state_handler),
            triggerable_animations: HashMap::new(),
            sound_handler: None,
            particle_handler: None,
            custom_handler: None,
            additive: false,
            transition_ticks,
            animation_speed: 1.0,
            handles_triggered: false,
            easing_override: None,
            timeline: None,
            play_state: PlayState::Stop,
            current_raw: None,
            transition_from: None,
            animation_point: None,
            timeline_time: NOT_ANIMATING,
            last_animatable_age: 0.0,
            triggered_anim_time: NOT_TRIGGERED,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn play_state(&self) -> PlayState {
        self.play_state
    }

    pub fn transition_ticks(&self) -> i32 {
        self.transition_ticks
    }

    pub fn animation_speed(&self) -> f64 {
        self.animation_speed
    }

    pub fn current_animation_time(&self) -> f64 {
        self.animation_point.as_ref().map_or(0.0, |p| p.anim_time)
    }

    pub fn is_playing_triggered_animation(&self) -> bool {
        self.triggered_anim_time >= 0.0
            && self.animation_point.is_some()
            && self.timeline.is_some()
            && self.timeline_time >= 0.0
    }

    pub fn has_animation_finished(&self) -> bool {
        let (Some(point), Some(timeline)) = (&self.animation_point, &self.timeline) else {
            return false;
        };
        if !point.has_finished() {
            return false;
        }
        self.timeline_time == FINISHED_ANIMATING
            || self.timeline_time >= timeline.last_animation_end_time()
    }

    pub fn is_animating_bones(&self) -> bool {
        let (Some(point), Some(timeline)) = (&self.animation_point, &self.timeline) else {
            return false;
        };
        if self.timeline_time < 0.0 {
            return false;
        }
        if self.play_state == PlayState::Stop && timeline.transition_ticks() == 0 {
            return false;
        }
        !point.animation.bone_animations.is_empty()
            || self
                .transition_from
                .as_ref()
                .is_some_and(|p| !p.animation.bone_animations.is_empty())
    }

    pub fn with_animation_speed(mut self, speed: f64) -> Self {
        self.animation_speed = speed;
        self
    }

    pub fn with_transition_ticks(mut self, ticks: i32) -> Self {
        self.transition_ticks = ticks;
        self
    }

    pub fn with_override_easing(mut self, easing: EasingType) -> Self {
        self.easing_override = Some(easing);
        self
    }

    pub fn additive_animations(mut self) -> Self {
        self.additive = true;
        self
    }

    pub fn receive_triggered_animations(mut self) -> Self {
        self.handles_triggered = true;
        self
    }

    pub fn triggerable_anim(mut self, name: impl Into<String>, animation: RawAnimation) -> Self {
        self.triggerable_animations.insert(name.into(), animation);
        self
    }

    pub fn with_sound_keyframe_handler<F>(mut self, handler: F) -> Self
    where
        F: FnMut(&SoundKeyframeData, &GeoRenderState) + Send + Sync + 'static,
    {
        self.sound_handler = Some(Box::new(handler));
        self
    }

    pub fn with_particle_keyframe_handler<F>(mut self, handler: F) -> Self
    where
        F: FnMut(&ParticleKeyframeData, &GeoRenderState) + Send + Sync + 'static,
    {
        self.particle_handler = Some(Box::new(handler));
        self
    }

    pub fn with_custom_instruction_keyframe_handler<F>(mut self, handler: F) -> Self
    where
        F: FnMut(&CustomInstructionKeyframeData, &GeoRenderState) + Send + Sync + 'static,
    {
        self.custom_handler = Some(Box::new(handler));
        self
    }

    /// Set the active animation chain (duplicate calls with the same animation are no-ops unless
    /// stopped).
    pub fn set_animation(&mut self, raw: RawAnimation) {
        if raw.stage_count() == 0 {
            return;
        }
        if self.current_raw.as_ref() == Some(&raw) && self.play_state != PlayState::Stop {
            return;
        }
        self.current_raw = Some(raw);
        self.transition_from = if self.timeline_time > 0.0 {
            self.animation_point.clone()
        } else {
            None
        };
        self.animation_point = None;
        self.triggered_anim_time = NOT_TRIGGERED;
    }

    /// Trigger a registered triggerable animation by name at `current_tick`.
    pub fn trigger_animation(&mut self, anim_name: &str, current_tick: f64) -> bool {
        let Some(raw) = self.triggerable_animations.get(anim_name).cloned() else {
            return false;
        };
        self.current_raw = Some(raw);
        self.transition_from = if self.timeline_time > 0.0 {
            self.animation_point.clone()
        } else {
            None
        };
        self.triggered_anim_time = current_tick;
        self.animation_point = None;
        self.play_state = PlayState::Continue;
        true
    }

    /// Stop a currently triggered animation immediately.
    pub fn stop_triggered_animation(&mut self) -> bool {
        if self.triggered_anim_time == NOT_TRIGGERED {
            return false;
        }
        self.triggered_anim_time = NOT_TRIGGERED;
        if let (Some(timeline), Some(point)) = (&self.timeline, &mut self.animation_point) {
            self.timeline_time = timeline.last_animation_end_time();
            point.loop_type = LoopType::PlayOnce;
        } else {
            self.reset();
        }
        true
    }

    /// Reset this controller back to its idle/blank state.
    pub fn reset(&mut self) {
        self.play_state = PlayState::Stop;
        self.transition_from = None;
        self.animation_point = None;
        self.timeline = None;
        self.current_raw = None;
        self.timeline_time = 0.0;
        self.triggered_anim_time = NOT_TRIGGERED;
    }

    /// Advance this controller to `animatable_age` (in ticks) and extract its [`ControllerState`]
    /// if it is actively animating bones.
    pub fn extract_state<F>(
        &mut self,
        animatable_age: f64,
        first_render_tick: f64,
        partial_tick: f32,
        is_moving: bool,
        render_state: &GeoRenderState,
        mut query_values: HashMap<String, f64>,
        resolve_animation: F,
    ) -> Option<ControllerState>
    where
        F: FnMut(&str) -> Option<Arc<Animation>>,
    {
        let was_stopped = self.play_state == PlayState::Stop;
        let prev_transition_ticks = self.transition_ticks;
        let prev_raw = self.current_raw.clone();
        let prev_speed = self.animation_speed;
        let prev_timeline_time = self.timeline_time;

        let linear_age = safety_check_tick_linearity(animatable_age, self.last_animatable_age);
        let time_delta = if self.play_state == PlayState::Pause {
            0.0
        } else {
            (linear_age - self.last_animatable_age) / 20.0 * prev_speed
        };

        if let Some(timeline) = &self.timeline {
            if self.timeline_time >= 0.0 {
                self.timeline_time =
                    clamp_non_negative(self.timeline_time + time_delta, timeline.total_time());
            }
        } else {
            self.timeline_time = NOT_ANIMATING;
        }
        self.last_animatable_age = animatable_age;

        if self.triggered_anim_time == NOT_TRIGGERED || self.handles_triggered {
            let mut test = AnimationTest {
                controller_name: &self.name,
                is_moving,
                animatable_age,
                partial_tick,
                current_animation: self.current_raw.as_ref(),
                is_playing_triggered: self.is_playing_triggered_animation(),
                has_finished: self.has_animation_finished(),
                render_state,
                pending_animation: None,
            };
            let next_state = (self.state_handler)(&mut test);
            let pending = test.pending_animation;
            if let Some(anim) = pending {
                self.set_animation(anim);
            }
            self.play_state = next_state;
        }

        if self.play_state != PlayState::Stop {
            if self.animation_point.is_none() || prev_raw != self.current_raw {
                self.initialize_new_animation(
                    animatable_age,
                    first_render_tick,
                    prev_speed,
                    prev_transition_ticks,
                    render_state,
                    resolve_animation,
                );
            } else if self.timeline_time >= 0.0
                || ((time_delta < 0.0) == (self.timeline_time == FINISHED_ANIMATING))
            {
                self.progress_existing_animation(prev_timeline_time, time_delta, render_state);
            }
        } else if !was_stopped {
            if self.timeline_time >= 0.0 {
                self.timeline_time = self
                    .timeline
                    .as_ref()
                    .map_or(NOT_ANIMATING, AnimationTimeline::last_animation_end_time);
            }
        } else if self.animation_point.is_some()
            && self.timeline.is_some()
            && (self.timeline_time >= 0.0
                || ((time_delta < 0.0) == (self.timeline_time == FINISHED_ANIMATING)))
        {
            self.progress_existing_animation(prev_timeline_time, time_delta, render_state);
        }

        if !self.is_animating_bones() {
            return None;
        }

        let timeline = self.timeline.as_ref()?;
        let point = self.animation_point.clone()?;
        query_values.insert("query.anim_time".into(), point.anim_time);
        query_values.insert("query.controller_speed".into(), self.animation_speed);
        query_values.insert("query.frame_alpha".into(), f64::from(partial_tick));
        query_values.insert(
            "query.life_time".into(),
            (animatable_age - first_render_tick) / 20.0,
        );

        Some(ControllerState {
            animation_point: point,
            prev_animation_point: self.transition_from.clone(),
            transition_time: timeline.transition_time(self.timeline_time),
            transition_ticks: timeline.transition_ticks(),
            additive: self.additive,
            easing_override: self.easing_override,
            query_values,
        })
    }

    fn initialize_new_animation<F>(
        &mut self,
        animatable_age: f64,
        first_render_tick: f64,
        prev_speed: f64,
        prev_transition_ticks: i32,
        render_state: &GeoRenderState,
        resolve_animation: F,
    ) where
        F: FnMut(&str) -> Option<Arc<Animation>>,
    {
        let Some(raw) = self.current_raw.as_ref() else {
            return;
        };
        let transition_ticks = if self.triggered_anim_time > 0.0 {
            prev_transition_ticks
        } else {
            self.transition_ticks
        };
        let Some(timeline) = AnimationTimeline::create(raw, transition_ticks, resolve_animation)
        else {
            return;
        };

        let mut start_offset = if self.triggered_anim_time >= 0.0 {
            (safety_check_tick_linearity(animatable_age, self.triggered_anim_time)
                - self.triggered_anim_time)
                / 20.0
                * prev_speed
        } else {
            0.0
        };

        let first_offset = if (animatable_age - first_render_tick).abs() < 1e-6 {
            let offset = timeline.animation_stage(0.0).start_time;
            start_offset = start_offset.max(offset);
            offset
        } else {
            0.0
        };

        self.timeline_time = start_offset;
        self.animation_point = Some(timeline.create_animation_point(
            self.timeline_time,
            self.animation_point.as_ref(),
            self.easing_override,
        ));
        if start_offset > first_offset {
            self.fire_markers(&timeline, first_offset, start_offset, render_state);
        }
        self.timeline = Some(timeline);
    }

    fn progress_existing_animation(
        &mut self,
        prev_time: f64,
        time_advanced: f64,
        render_state: &GeoRenderState,
    ) {
        if time_advanced == 0.0 {
            return;
        }
        let Some(timeline) = self.timeline.clone() else {
            return;
        };
        let Some(point) = self.animation_point.clone() else {
            return;
        };

        let backtracking = time_advanced < 0.0;
        if self.timeline_time < 0.0 && (backtracking == (self.timeline_time == FINISHED_ANIMATING))
        {
            self.timeline_time = if backtracking {
                timeline.total_time()
            } else {
                0.0
            };
        }

        let prev_stage = timeline.animation_stage(prev_time);
        let cur_stage = timeline.animation_stage(self.timeline_time);
        let stage_changed = (prev_stage.start_time - cur_stage.start_time).abs() > 1e-9;

        if self.transition_from.is_some() && stage_changed {
            self.transition_from = None;
        }

        if stage_changed || self.timeline_time >= cur_stage.end_time {
            let pre_loop_time = self.timeline_time;
            if !backtracking && self.play_state != PlayState::Stop {
                let effective_loop = match point.loop_type {
                    LoopType::Default => point.animation.loop_type,
                    other => other,
                };
                let keep_playing = match effective_loop {
                    LoopType::Loop => {
                        self.timeline_time =
                            prev_stage.start_time + (self.timeline_time - prev_stage.end_time);
                        true
                    }
                    LoopType::HoldOnLastFrame => {
                        self.timeline_time = prev_stage.end_time;
                        true
                    }
                    LoopType::PlayOnce | LoopType::Default => false,
                };
                if keep_playing {
                    self.fire_markers(&timeline, prev_time, prev_stage.end_time, render_state);
                    self.animation_point = Some(timeline.create_animation_point(
                        self.timeline_time,
                        Some(&point),
                        self.easing_override,
                    ));
                    self.transition_from = None;
                    if self.timeline_time > prev_stage.start_time
                        && self.timeline_time < pre_loop_time.min(prev_stage.end_time)
                    {
                        self.fire_markers(
                            &timeline,
                            prev_stage.start_time,
                            self.timeline_time,
                            render_state,
                        );
                    }
                    return;
                }
            }
            if prev_time < cur_stage.end_time
                && self.timeline_time < timeline.last_animation_end_time()
            {
                self.transition_from = if prev_time < self.timeline_time {
                    Some(point.clone())
                } else {
                    Some(timeline.create_animation_point(
                        cur_stage.end_time,
                        None,
                        self.easing_override,
                    ))
                };
            }
        }

        self.fire_markers(&timeline, prev_time, self.timeline_time, render_state);
        self.animation_point = Some(timeline.create_animation_point(
            self.timeline_time,
            Some(&point),
            self.easing_override,
        ));

        let reached_end = if time_advanced > 0.0 {
            self.timeline_time >= timeline.total_time()
        } else {
            self.timeline_time == 0.0
        };
        if reached_end {
            self.timeline_time = if backtracking {
                NOT_ANIMATING
            } else {
                FINISHED_ANIMATING
            };
        }
    }

    fn fire_markers(
        &mut self,
        timeline: &AnimationTimeline,
        from: f64,
        to: f64,
        render_state: &GeoRenderState,
    ) {
        if let Some(handler) = self.sound_handler.as_mut() {
            let markers = timeline.collect_markers_between(from, to, |anim| {
                anim.keyframe_markers
                    .sounds
                    .iter()
                    .map(|m| (m.time, m.clone()))
                    .collect()
            });
            for m in &markers {
                handler(m, render_state);
            }
        }
        if let Some(handler) = self.particle_handler.as_mut() {
            let markers = timeline.collect_markers_between(from, to, |anim| {
                anim.keyframe_markers
                    .particles
                    .iter()
                    .map(|m| (m.time, m.clone()))
                    .collect()
            });
            for m in &markers {
                handler(m, render_state);
            }
        }
        if let Some(handler) = self.custom_handler.as_mut() {
            let markers = timeline.collect_markers_between(from, to, |anim| {
                anim.keyframe_markers
                    .custom_instructions
                    .iter()
                    .map(|m| (m.time, m.clone()))
                    .collect()
            });
            for m in &markers {
                handler(m, render_state);
            }
        }
    }
}

fn safety_check_tick_linearity(current: f64, compare_to: f64) -> f64 {
    if current > compare_to {
        return current;
    }
    if current < compare_to - 1.0 {
        return compare_to;
    }
    compare_to.trunc() + (current - current.trunc())
}
