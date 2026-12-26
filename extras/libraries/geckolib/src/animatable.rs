//! Animatable traits, `AnimatableManager`, `AnimatableInstanceCache`, `DataTicket`,
//! `GeoRenderState`, `DefaultAnimations`, and per-stack animation ID component descriptor.

use crate::animation::{AnimationController, ControllerState, PlayState, RawAnimation};
use mod_api::{Component, Tag};
use std::any::Any;
use std::collections::HashMap;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

/// Component ID for GeckoLib's per-stack animation identity (`geckolib:stack_animatable_id`).
pub const STACK_ANIMATABLE_ID: &str = "geckolib:stack_animatable_id";

/// Typed [`mod_api::Component`] descriptor for `geckolib:stack_animatable_id` (`i64`).
#[derive(Clone, Copy, Debug, Default)]
pub struct StackAnimatableIdComponent;

impl Component for StackAnimatableIdComponent {
    type Value = i64;

    fn id(&self) -> &str {
        STACK_ANIMATABLE_ID
    }

    fn decode(&self, value: &Tag) -> Option<i64> {
        match value {
            Tag::Long(v) => Some(*v),
            Tag::Int(v) => Some(i64::from(*v)),
            _ => None,
        }
    }

    fn encode(&self, value: i64) -> Tag {
        Tag::Long(value)
    }
}

/// Process-wide monotonic generator for per-stack animation IDs (`GeoItem.getOrAssignId`).
static NEXT_STACK_ID: AtomicI64 = AtomicI64::new(1);

/// Allocate a fresh positive per-stack animation ID.
pub fn next_stack_animatable_id() -> i64 {
    NEXT_STACK_ID.fetch_add(1, Ordering::Relaxed)
}

/// Typed key for attaching arbitrary data to a [`GeoRenderState`], matching GeckoLib's `DataTicket<D>`.
#[derive(Debug)]
pub struct DataTicket<D: Send + Sync + 'static> {
    id: &'static str,
    _marker: PhantomData<fn() -> D>,
}

impl<D: Send + Sync + 'static> Clone for DataTicket<D> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<D: Send + Sync + 'static> Copy for DataTicket<D> {}

impl<D: Send + Sync + 'static> DataTicket<D> {
    /// Define a `DataTicket` with a unique static ID string.
    pub const fn new(id: &'static str) -> Self {
        Self {
            id,
            _marker: PhantomData,
        }
    }

    /// The ticket's unique ID string.
    pub const fn id(&self) -> &'static str {
        self.id
    }
}

/// Standard GeckoLib `DataTicket`s matching `com.geckolib.constant.DataTickets`.
pub struct DataTickets;

impl DataTickets {
    pub const TICK: DataTicket<f64> = DataTicket::new("tick");
    pub const PACKED_LIGHT: DataTicket<u32> = DataTicket::new("packed_light");
    pub const PACKED_OVERLAY: DataTicket<u32> = DataTicket::new("packed_overlay");
    pub const HAS_GLINT: DataTicket<bool> = DataTicket::new("has_glint");
    pub const IS_MOVING: DataTicket<bool> = DataTicket::new("is_moving");
    pub const IS_DEAD_OR_DYING: DataTicket<bool> = DataTicket::new("is_dead_or_dying");
    pub const IS_BABY: DataTicket<bool> = DataTicket::new("is_baby");
    pub const IS_IN_WATER: DataTicket<bool> = DataTicket::new("is_in_water");
    pub const ENTITY_YAW: DataTicket<f32> = DataTicket::new("entity_yaw");
    pub const ENTITY_BODY_YAW: DataTicket<f32> = DataTicket::new("entity_body_yaw");
    pub const ENTITY_PITCH: DataTicket<f32> = DataTicket::new("entity_pitch");
    pub const POSITION: DataTicket<[f64; 3]> = DataTicket::new("position");
    pub const RENDER_COLOR: DataTicket<u32> = DataTicket::new("render_color");
    pub const ANIMATION_CONTROLLER_STATES: DataTicket<Vec<ControllerState>> =
        DataTicket::new("animation_controller_states");
}

/// Per-frame typed data map for rendering a GeckoLib object, matching GeckoLib's `GeoRenderState`.
#[derive(Default)]
pub struct GeoRenderState {
    data: HashMap<&'static str, Arc<dyn Any + Send + Sync>>,
    animatable: Option<Arc<dyn Any + Send + Sync>>,
    pub partial_tick: f32,
    pub animatable_age: f64,
    pub packed_light: u32,
}

impl GeoRenderState {
    pub fn new(animatable_age: f64, partial_tick: f32, packed_light: u32) -> Self {
        Self {
            data: HashMap::new(),
            animatable: None,
            partial_tick,
            animatable_age,
            packed_light,
        }
    }

    /// Attach the animatable instance to this frame's render state so controller state handlers
    /// and keyframe handlers can inspect it (`AnimationTest::animatable`).
    pub fn with_animatable(mut self, animatable: Arc<dyn Any + Send + Sync>) -> Self {
        self.animatable = Some(animatable);
        self
    }

    /// Set or replace the animatable instance attached to this render state.
    pub fn set_animatable(&mut self, animatable: Arc<dyn Any + Send + Sync>) {
        self.animatable = Some(animatable);
    }

    /// Access the animatable instance attached to this render state, if present and of type `A`.
    pub fn animatable<A: Send + Sync + 'static>(&self) -> Option<&A> {
        self.animatable.as_deref()?.downcast_ref::<A>()
    }

    /// Store a typed value under `ticket`.
    pub fn add_data<D: Send + Sync + 'static>(&mut self, ticket: DataTicket<D>, value: D) {
        self.data.insert(ticket.id(), Arc::new(value));
    }

    /// Whether `ticket` is present in this render state.
    pub fn has_data<D: Send + Sync + 'static>(&self, ticket: DataTicket<D>) -> bool {
        self.data.contains_key(ticket.id())
    }

    /// Retrieve a reference to the value stored under `ticket`, if present and of type `D`.
    pub fn get_data<D: Send + Sync + 'static>(&self, ticket: DataTicket<D>) -> Option<&D> {
        self.data.get(ticket.id())?.downcast_ref::<D>()
    }

    /// Retrieve a cloned value under `ticket`, or `default` if absent.
    pub fn get_or_default<D: Clone + Send + Sync + 'static>(
        &self,
        ticket: DataTicket<D>,
        default: D,
    ) -> D {
        self.get_data(ticket).cloned().unwrap_or(default)
    }
}

/// Holds all [`AnimationController`]s (in registration order) and per-instance timing for one
/// animated object instance.
pub struct AnimatableManager {
    controllers: Vec<AnimationController>,
    first_render_tick: Option<f64>,
    last_render_tick: f64,
}

impl Default for AnimatableManager {
    fn default() -> Self {
        Self::new()
    }
}

impl AnimatableManager {
    pub fn new() -> Self {
        Self {
            controllers: Vec::new(),
            first_render_tick: None,
            last_render_tick: 0.0,
        }
    }

    /// Register an [`AnimationController`] on this manager, preserving registration order.
    pub fn add_controller(&mut self, controller: AnimationController) {
        if let Some(existing) = self
            .controllers
            .iter_mut()
            .find(|c| c.name() == controller.name())
        {
            *existing = controller;
        } else {
            self.controllers.push(controller);
        }
    }

    /// Access all registered controllers mutably in registration order.
    pub fn controllers_mut(&mut self) -> impl Iterator<Item = &mut AnimationController> {
        self.controllers.iter_mut()
    }

    /// Look up a controller by name.
    pub fn controller_mut(&mut self, name: &str) -> Option<&mut AnimationController> {
        self.controllers.iter_mut().find(|c| c.name() == name)
    }

    /// Whether this manager owns a controller with the given name.
    pub fn has_controller(&self, name: &str) -> bool {
        self.controllers.iter().any(|c| c.name() == name)
    }

    /// Trigger a named triggerable animation on `controller_name` (or all controllers if `None`).
    pub fn trigger_anim(
        &mut self,
        controller_name: Option<&str>,
        anim_name: &str,
        current_tick: f64,
    ) -> bool {
        match controller_name {
            Some(name) => self
                .controller_mut(name)
                .is_some_and(|c| c.trigger_animation(anim_name, current_tick)),
            None => {
                let mut any = false;
                for c in &mut self.controllers {
                    if c.trigger_animation(anim_name, current_tick) {
                        any = true;
                    }
                }
                any
            }
        }
    }

    /// Stop a triggered animation on `controller_name` (or all controllers if `None`).
    pub fn stop_triggered_anim(&mut self, controller_name: Option<&str>) -> bool {
        match controller_name {
            Some(name) => self
                .controller_mut(name)
                .is_some_and(AnimationController::stop_triggered_animation),
            None => {
                let mut any = false;
                for c in &mut self.controllers {
                    if c.stop_triggered_animation() {
                        any = true;
                    }
                }
                any
            }
        }
    }

    /// Record that this instance rendered at `tick`, returning `first_render_tick`.
    pub fn mark_rendered_at(&mut self, tick: f64) -> f64 {
        self.last_render_tick = tick;
        *self.first_render_tick.get_or_insert(tick)
    }

    pub fn first_render_tick(&self) -> f64 {
        self.first_render_tick.unwrap_or(0.0)
    }
}

/// Core trait implemented by any GeckoLib-animated object (entity, block entity, item, armor).
pub trait GeoAnimatable: Send + Sync + 'static {
    /// Register this animatable's [`AnimationController`]s into `manager`.
    fn register_controllers(&self, manager: &mut AnimatableManager);
}

/// Thread-safe per-instance cache of [`AnimatableManager`]s, keyed by instance ID (`i64`).
///
/// Mirrors GeckoLib 26.3's `SingletonAnimatableInstanceCache` / `InstancedAnimatableInstanceCache`
/// (unbounded by key, cleared on client level unload and per-instance via [`Self::remove`]).
/// Runs caller-provided init closures outside the cache lock so a panicking controller factory
/// never poisons the cache.
pub struct AnimatableInstanceCache {
    managers: Mutex<HashMap<i64, Arc<Mutex<AnimatableManager>>>>,
}

impl Default for AnimatableInstanceCache {
    fn default() -> Self {
        Self::new()
    }
}

impl AnimatableInstanceCache {
    pub fn new() -> Self {
        Self {
            managers: Mutex::new(HashMap::new()),
        }
    }

    /// Look up or initialize the [`AnimatableManager`] for `instance_id`.
    ///
    /// Runs `init` outside the cache mutex so a panic in a mod's controller factory does not
    /// poison the cache for subsequent frames or entities.
    pub fn manager_for<F>(&self, instance_id: i64, init: F) -> Arc<Mutex<AnimatableManager>>
    where
        F: FnOnce(&mut AnimatableManager),
    {
        {
            let guard = self
                .managers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(existing) = guard.get(&instance_id) {
                return Arc::clone(existing);
            }
        }
        let mut mgr = AnimatableManager::new();
        init(&mut mgr);
        let candidate = Arc::new(Mutex::new(mgr));
        let mut guard = self
            .managers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(guard.entry(instance_id).or_insert(candidate))
    }

    /// Number of currently cached instances.
    pub fn len(&self) -> usize {
        self.managers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Whether the cache holds no instances.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Remove a cached instance (e.g. when an entity/block entity unloads).
    pub fn remove(&self, instance_id: i64) {
        self.managers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&instance_id);
    }

    /// Clear all cached instances.
    pub fn clear(&self) {
        self.managers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
}

/// Common prebuilt [`RawAnimation`]s and generic controllers matching GeckoLib's `DefaultAnimations`.
pub struct DefaultAnimations;

impl DefaultAnimations {
    pub fn idle() -> RawAnimation {
        RawAnimation::begin().then_loop("misc.idle")
    }

    pub fn walk() -> RawAnimation {
        RawAnimation::begin().then_loop("move.walk")
    }

    pub fn run() -> RawAnimation {
        RawAnimation::begin().then_loop("move.run")
    }

    pub fn fly() -> RawAnimation {
        RawAnimation::begin().then_loop("move.fly")
    }

    pub fn swim() -> RawAnimation {
        RawAnimation::begin().then_loop("move.swim")
    }

    pub fn living() -> RawAnimation {
        RawAnimation::begin().then_loop("misc.living")
    }

    pub fn die() -> RawAnimation {
        RawAnimation::begin().then_play_and_hold("misc.die")
    }

    /// A generic idle/walk controller switching between `"move.walk"` and `"misc.idle"`.
    pub fn generic_walk_idle_controller() -> AnimationController {
        AnimationController::new("Walk/Idle", 0, |test| {
            if test.is_moving() {
                test.set_and_continue(Self::walk())
            } else {
                test.set_and_continue(Self::idle())
            }
        })
    }

    /// A generic idle-only controller looping `"misc.idle"`.
    pub fn generic_idle_controller() -> AnimationController {
        AnimationController::new("Idle", 0, |test| test.set_and_continue(Self::idle()))
    }

    /// A generic walk-only controller that stops when stationary.
    pub fn generic_walk_controller() -> AnimationController {
        AnimationController::new("Walk", 0, |test| {
            if test.is_moving() {
                test.set_and_continue(Self::walk())
            } else {
                PlayState::Stop
            }
        })
    }
}
