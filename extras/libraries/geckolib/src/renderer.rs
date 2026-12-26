//! GeckoLib renderers built on Sunrise's typed mod-API draw surfaces (`BlockEntityDrawContext`,
//! `SpecialModelCollector`, `EntityRenderLayer`, `FrameModel`) without duplicating Sunrise's
//! rendering pipeline.

use crate::animatable::{AnimatableInstanceCache, AnimatableManager, DataTickets, GeoRenderState};
use crate::animation::{AnimationController, AnimationProcessor, BoneSnapshots, ControllerState};
use crate::cache::model::{BakedGeoModel, GeoBone, GeoCube, GeoQuad};
use glam::{EulerRot, Mat4, Quat, Vec3};
use mod_api::{
    ArmorLayerSlot, BlockEntityDrawContext, FrameModel, SpecialModelBakeContext,
    SpecialModelCollector, SpecialModelGeometry, SpecialModelQuad, SpecialModelSubmitOptions,
    SpecialModelTints,
};
use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;

/// Factory producing the initial [`AnimationController`]s for each animated instance.
pub type ControllerFactory = Arc<dyn Fn() -> Vec<AnimationController> + Send + Sync>;

fn resolve_runtime(runtime: &Option<Arc<crate::GeckoLibRuntime>>) -> &crate::GeckoLibRuntime {
    match runtime {
        Some(rt) => rt,
        None => crate::runtime(),
    }
}

/// Submit a posed [`BakedGeoModel`] to Sunrise's [`BlockEntityDrawContext`] (used by
/// `GeoEntityRenderer`, `GeoBlockRenderer`, and `GeoArmorRenderer`).
///
/// Uses an explicit stack so arbitrarily deep bone chains never recurse on the call stack.
pub fn submit_geo_model(
    model: &BakedGeoModel,
    snapshots: &BoneSnapshots,
    texture_sprite: &str,
    tint_rgb: u32,
    draw: &mut dyn BlockEntityDrawContext,
) {
    for &root_idx in &model.top_level_bones {
        submit_bone_subtree(model, root_idx, snapshots, texture_sprite, tint_rgb, draw);
    }
}

/// Submit a single bone subtree rooted at `root_idx` iteratively (used by `GeoArmorRenderer` for
/// per-slot bone roots).
pub fn submit_bone_subtree(
    model: &BakedGeoModel,
    root_idx: usize,
    snapshots: &BoneSnapshots,
    texture_sprite: &str,
    tint_rgb: u32,
    draw: &mut dyn BlockEntityDrawContext,
) {
    enum Step {
        Enter(usize),
        Exit,
    }
    let mut stack = vec![Step::Enter(root_idx)];
    while let Some(step) = stack.pop() {
        match step {
            Step::Exit => draw.pop(),
            Step::Enter(idx) => {
                let Some(bone) = model.bones.get(idx) else {
                    continue;
                };
                let snap = snapshots.get_index(idx);
                let hidden = snap.is_some_and(|s| s.hidden);
                let children_hidden = snap.is_some_and(|s| s.children_hidden);

                draw.push();
                apply_bone_pose(bone, snap, draw);

                if !hidden {
                    for cube in &bone.cubes {
                        submit_cube(cube, texture_sprite, tint_rgb, draw);
                    }
                }

                stack.push(Step::Exit);
                if !children_hidden {
                    for &child_idx in bone.children.iter().rev() {
                        stack.push(Step::Enter(child_idx));
                    }
                }
            }
        }
    }
}

/// Apply GeckoLib's exact bone transform sequence (`RenderUtil.prepMatrixForBone`) to `draw`.
fn apply_bone_pose(
    bone: &GeoBone,
    snap: Option<&crate::animation::BoneSnapshot>,
    draw: &mut dyn BlockEntityDrawContext,
) {
    let (trans, rot, scale) = match snap {
        Some(s) => (s.translation, bone.base_rotation + s.rotation, s.scale),
        None => (Vec3::ZERO, bone.base_rotation, Vec3::ONE),
    };

    if trans != Vec3::ZERO {
        // GeckoLib `RenderUtil.translateMatrixToBone`: Bedrock +X points opposite to Java +X.
        draw.translate([-trans.x / 16.0, trans.y / 16.0, trans.z / 16.0]);
    }

    let pivot = [
        bone.pivot.x / 16.0,
        bone.pivot.y / 16.0,
        bone.pivot.z / 16.0,
    ];
    let has_pivot = bone.pivot != Vec3::ZERO;
    if has_pivot {
        draw.translate(pivot);
    }

    if rot.z != 0.0 {
        draw.rotate_about([0.0, 0.0, 1.0], rot.z.to_degrees(), [0.0; 3]);
    }
    if rot.y != 0.0 {
        draw.rotate_about([0.0, 1.0, 0.0], rot.y.to_degrees(), [0.0; 3]);
    }
    if rot.x != 0.0 {
        draw.rotate_about([1.0, 0.0, 0.0], rot.x.to_degrees(), [0.0; 3]);
    }

    if scale != Vec3::ONE {
        draw.scale([scale.x, scale.y, scale.z]);
    }

    if has_pivot {
        draw.translate([-pivot[0], -pivot[1], -pivot[2]]);
    }
}

fn submit_cube(
    cube: &GeoCube,
    texture_sprite: &str,
    tint_rgb: u32,
    draw: &mut dyn BlockEntityDrawContext,
) {
    if cube.has_rotation {
        draw.push();
        let pivot = [
            cube.pivot.x / 16.0,
            cube.pivot.y / 16.0,
            cube.pivot.z / 16.0,
        ];
        draw.translate(pivot);
        if cube.rotation.z != 0.0 {
            draw.rotate_about([0.0, 0.0, 1.0], cube.rotation.z.to_degrees(), [0.0; 3]);
        }
        if cube.rotation.y != 0.0 {
            draw.rotate_about([0.0, 1.0, 0.0], cube.rotation.y.to_degrees(), [0.0; 3]);
        }
        if cube.rotation.x != 0.0 {
            draw.rotate_about([1.0, 0.0, 0.0], cube.rotation.x.to_degrees(), [0.0; 3]);
        }
        draw.translate([-pivot[0], -pivot[1], -pivot[2]]);
    }

    for quad in cube.quads.iter().flatten() {
        submit_quad(quad, texture_sprite, tint_rgb, draw);
    }

    if cube.has_rotation {
        draw.pop();
    }
}

fn submit_quad(
    quad: &GeoQuad,
    texture_sprite: &str,
    tint_rgb: u32,
    draw: &mut dyn BlockEntityDrawContext,
) {
    let corners = [
        quad.vertices[0].pos.to_array(),
        quad.vertices[1].pos.to_array(),
        quad.vertices[2].pos.to_array(),
        quad.vertices[3].pos.to_array(),
    ];
    let u0 = quad.vertices[0].tex_u * 16.0;
    let v0 = quad.vertices[0].tex_v * 16.0;
    let u1 = quad.vertices[2].tex_u * 16.0;
    let v1 = quad.vertices[2].tex_v * 16.0;
    draw.quad(texture_sprite, corners, [u0, v0, u1, v1], tint_rgb);
}

/// Evaluate all `controller_states` onto fresh [`BoneSnapshots`] for `model`.
pub fn pose_model(model: &BakedGeoModel, controller_states: &[ControllerState]) -> BoneSnapshots {
    let mut snapshots = BoneSnapshots::from_model(model);
    for state in controller_states {
        AnimationProcessor::apply_controller_state(state, &mut snapshots);
    }
    snapshots
}

/// Per-bone baked [`SpecialModelGeometry`] leases for drawing a GeckoLib model inside a
/// [`mod_api::SpecialModelRenderer`].
pub struct BakedSpecialGeoModel {
    bone_geometries: HashMap<usize, SpecialModelGeometry>,
}

impl BakedSpecialGeoModel {
    /// Bake each bone's cubes into a [`SpecialModelGeometry`] against `bake_ctx`.
    pub fn bake(
        model: &BakedGeoModel,
        texture_sprite: &str,
        bake_ctx: &dyn SpecialModelBakeContext,
    ) -> Result<Self, String> {
        let mut bone_geometries = HashMap::new();
        for (idx, bone) in model.bones.iter().enumerate() {
            if bone.cubes.is_empty() {
                continue;
            }
            let mut quads = Vec::new();
            for cube in &bone.cubes {
                let cube_mat = cube_local_matrix(cube);
                for quad in cube.quads.iter().flatten() {
                    let positions = quad.vertices.map(|v| {
                        if cube.has_rotation {
                            cube_mat.transform_point3(v.pos).to_array()
                        } else {
                            v.pos.to_array()
                        }
                    });
                    let uv = quad.vertices.map(|v| [v.tex_u, v.tex_v]);
                    quads.push(SpecialModelQuad::new(positions, uv, texture_sprite));
                }
            }
            if !quads.is_empty() {
                let geom = bake_ctx.bake_geometry(&quads)?;
                bone_geometries.insert(idx, geom);
            }
        }
        Ok(Self { bone_geometries })
    }

    /// Submit `model` posed with `snapshots` into `collector` iteratively (stack-safe on deep
    /// bone chains).
    pub fn submit(
        &self,
        model: &BakedGeoModel,
        snapshots: &BoneSnapshots,
        tints: SpecialModelTints,
        options: SpecialModelSubmitOptions,
        collector: &mut SpecialModelCollector<'_>,
    ) -> Result<(), String> {
        let mut stack: Vec<(usize, Mat4)> = model
            .top_level_bones
            .iter()
            .rev()
            .map(|&idx| (idx, Mat4::IDENTITY))
            .collect();
        while let Some((idx, parent_mat)) = stack.pop() {
            let Some(bone) = model.bones.get(idx) else {
                continue;
            };
            let snap = snapshots.get_index(idx);
            let hidden = snap.is_some_and(|s| s.hidden);
            let children_hidden = snap.is_some_and(|s| s.children_hidden);
            let world_mat = parent_mat * bone_local_matrix(bone, snap);

            if !hidden && let Some(geom) = self.bone_geometries.get(&idx) {
                collector.with_pose(mat4_to_row_major_3x4(world_mat), |c| {
                    c.submit_model(geom, tints.clone(), options)
                })?;
            }
            if !children_hidden {
                for &child_idx in bone.children.iter().rev() {
                    stack.push((child_idx, world_mat));
                }
            }
        }
        Ok(())
    }
}

fn bone_local_matrix(bone: &GeoBone, snap: Option<&crate::animation::BoneSnapshot>) -> Mat4 {
    let (trans, rot, scale) = match snap {
        Some(s) => (s.translation, bone.base_rotation + s.rotation, s.scale),
        None => (Vec3::ZERO, bone.base_rotation, Vec3::ONE),
    };
    let pivot = bone.pivot / 16.0;
    // GeckoLib `RenderUtil.translateMatrixToBone`: Bedrock +X is negated.
    Mat4::from_translation(Vec3::new(-trans.x, trans.y, trans.z) / 16.0)
        * Mat4::from_translation(pivot)
        * Mat4::from_quat(Quat::from_euler(EulerRot::ZYX, rot.z, rot.y, rot.x))
        * Mat4::from_scale(scale)
        * Mat4::from_translation(-pivot)
}

fn cube_local_matrix(cube: &GeoCube) -> Mat4 {
    if !cube.has_rotation {
        return Mat4::IDENTITY;
    }
    let pivot = cube.pivot / 16.0;
    Mat4::from_translation(pivot)
        * Mat4::from_quat(Quat::from_euler(
            EulerRot::ZYX,
            cube.rotation.z,
            cube.rotation.y,
            cube.rotation.x,
        ))
        * Mat4::from_translation(-pivot)
}

fn mat4_to_row_major_3x4(m: Mat4) -> [f32; 12] {
    let cols = m.to_cols_array_2d();
    [
        cols[0][0], cols[1][0], cols[2][0], cols[3][0], cols[0][1], cols[1][1], cols[2][1],
        cols[3][1], cols[0][2], cols[1][2], cols[2][2], cols[3][2],
    ]
}

/// Humanoid armor segment mapping matching GeckoLib's `GeoArmorRenderer.ArmorSegment`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ArmorSegment {
    Head,
    Chest,
    LeftArm,
    RightArm,
    LeftLeg,
    RightLeg,
    LeftFoot,
    RightFoot,
}

impl ArmorSegment {
    /// Default segments rendered for each [`ArmorLayerSlot`].
    pub const fn for_slot(slot: ArmorLayerSlot) -> &'static [Self] {
        match slot {
            ArmorLayerSlot::Head => &[Self::Head],
            ArmorLayerSlot::Chest => &[Self::Chest, Self::LeftArm, Self::RightArm],
            ArmorLayerSlot::Legs => &[Self::LeftLeg, Self::RightLeg],
            ArmorLayerSlot::Feet => &[Self::LeftFoot, Self::RightFoot],
        }
    }

    /// Default GeckoLib bone name for this armor segment.
    pub const fn default_bone_name(self) -> &'static str {
        match self {
            Self::Head => "armorHead",
            Self::Chest => "armorBody",
            Self::LeftArm => "armorLeftArm",
            Self::RightArm => "armorRightArm",
            Self::LeftLeg => "armorLeftLeg",
            Self::RightLeg => "armorRightLeg",
            Self::LeftFoot => "armorLeftBoot",
            Self::RightFoot => "armorRightBoot",
        }
    }

    /// Corresponding vanilla `FrameModel` part name on a humanoid body.
    pub const fn vanilla_part_name(self) -> &'static str {
        match self {
            Self::Head => "head",
            Self::Chest => "body",
            Self::LeftArm => "left_arm",
            Self::RightArm => "right_arm",
            Self::LeftLeg | Self::LeftFoot => "left_leg",
            Self::RightLeg | Self::RightFoot => "right_leg",
        }
    }

    /// Match a vanilla humanoid `ModelPart` position to GeckoLib armor bone translation
    /// (`GeoArmorRenderer.ArmorSegment.modelPartMatcher`).
    pub fn match_translation(self, x: f32, y: f32, z: f32) -> Vec3 {
        match self {
            Self::Head | Self::Chest => Vec3::new(x, -y, z),
            Self::LeftArm => Vec3::new(x - 5.0, 2.0 - y, z),
            Self::RightArm => Vec3::new(x + 5.0, 2.0 - y, z),
            Self::LeftLeg | Self::LeftFoot => Vec3::new(x - 2.0, 12.0 - y, z),
            Self::RightLeg | Self::RightFoot => Vec3::new(x + 2.0, 12.0 - y, z),
        }
    }
}

/// Copy humanoid limb poses from Sunrise's posed [`FrameModel`] onto GeckoLib's armor
/// [`BoneSnapshots`] (matching `GeoArmorRenderer.adjustModelBonesForRender`).
pub fn sync_armor_bones_to_humanoid(
    slot: ArmorLayerSlot,
    body: &dyn FrameModel,
    snapshots: &mut BoneSnapshots,
) {
    for &segment in ArmorSegment::for_slot(slot) {
        let Some(part) = body.part(segment.vanilla_part_name()) else {
            continue;
        };
        let Some(snap) = snapshots.get_mut(segment.default_bone_name()) else {
            continue;
        };
        let pose = part.pose();
        snap.rotation = Vec3::new(-pose.x_rot, -pose.y_rot, pose.z_rot);
        snap.translation = segment.match_translation(pose.x, pose.y, pose.z);
    }
}

/// Submit the armor segments for `slot` using GeckoLib's `GeoArmorRenderer` pose adjustment.
///
/// Sunrise's entity-layer draw surface is already Y-up at the entity's feet (`y = 0` feet,
/// `y = 1.5` neck), matching Bedrock geometry coordinates directly.
pub fn submit_armor_slot(
    model: &BakedGeoModel,
    slot: ArmorLayerSlot,
    snapshots: &BoneSnapshots,
    texture_sprite: &str,
    tint_rgb: u32,
    draw: &mut dyn BlockEntityDrawContext,
) {
    for &segment in ArmorSegment::for_slot(slot) {
        if let Some(root_idx) = model.get_bone_index(segment.default_bone_name()) {
            submit_bone_subtree(model, root_idx, snapshots, texture_sprite, tint_rgb, draw);
        }
    }
}

/// Shared [`mod_api::RenderDataKey`] used by [`GeoEntityRenderer`] and
/// [`mod_api::EntityRenderStateModifier`]s to carry a frame's [`GeoRenderState`]
/// across the P1 extraction boundary into host-less `submit`.
pub fn geo_render_state_key() -> mod_api::RenderDataKey<crate::GeoRenderState> {
    mod_api::RenderDataKey::new(
        mod_api::Identifier::parse("geckolib:render_state").expect("valid identifier"),
    )
}

/// Ready-to-register [`mod_api::EntityRenderer`] for a GeckoLib animated entity (wired to P1
/// render-state data, per-instance [`AnimatableManager`] controllers, and synced trigger payloads).
pub struct GeoEntityRenderer {
    model_id: String,
    texture_sprite: String,
    animation_set_id: Option<String>,
    default_animation: Option<String>,
    controller_factory: Option<ControllerFactory>,
    animatable: Option<Arc<dyn Any + Send + Sync>>,
    instances: Arc<AnimatableInstanceCache>,
    runtime: Option<Arc<crate::GeckoLibRuntime>>,
    tint_rgb: u32,
}

impl GeoEntityRenderer {
    /// Create a GeckoLib entity renderer referencing a model in [`crate::GeckoLibCache`].
    pub fn new(model_id: impl Into<String>, texture_sprite: impl Into<String>) -> Self {
        Self::new_with_runtime(None, model_id, texture_sprite)
    }

    fn new_with_runtime(
        runtime: Option<Arc<crate::GeckoLibRuntime>>,
        model_id: impl Into<String>,
        texture_sprite: impl Into<String>,
    ) -> Self {
        let instances = Arc::new(AnimatableInstanceCache::new());
        resolve_runtime(&runtime).register_instance_cache(&instances);
        Self {
            model_id: model_id.into(),
            texture_sprite: texture_sprite.into(),
            animation_set_id: None,
            default_animation: None,
            controller_factory: None,
            animatable: None,
            instances,
            runtime,
            tint_rgb: 0x00FF_FFFF,
        }
    }

    fn rt(&self) -> &crate::GeckoLibRuntime {
        resolve_runtime(&self.runtime)
    }

    /// Attach an animation set and default looping animation name from [`crate::GeckoLibCache`].
    pub fn with_animation(
        mut self,
        animation_set_id: impl Into<String>,
        animation_name: impl Into<String>,
    ) -> Self {
        self.animation_set_id = Some(animation_set_id.into());
        self.default_animation = Some(animation_name.into());
        self
    }

    /// Attach an animation set and a controller factory so each entity drives its own
    /// [`AnimatableManager`] and receives synced [`crate::network::EntityAnimTriggerPayload`]s.
    pub fn with_controllers<F>(mut self, animation_set_id: impl Into<String>, factory: F) -> Self
    where
        F: Fn() -> Vec<AnimationController> + Send + Sync + 'static,
    {
        self.animation_set_id = Some(animation_set_id.into());
        self.controller_factory = Some(Arc::new(factory));
        self
    }

    /// Attach the animatable this renderer animates, so controller state handlers and keyframe
    /// handlers read it through [`AnimationTest::animatable`](crate::AnimationTest::animatable)
    /// and [`GeoRenderState::animatable`].
    pub fn with_animatable<A: Send + Sync + 'static>(mut self, animatable: Arc<A>) -> Self {
        self.animatable = Some(animatable);
        self
    }

    /// Set the RGB tint multiplier (default white `0xFFFFFF`).
    pub fn with_tint(mut self, tint_rgb: u32) -> Self {
        self.tint_rgb = tint_rgb;
        self
    }

    fn pose_for_entity(
        &self,
        model: &BakedGeoModel,
        entity: &mod_api::EntityRenderState,
    ) -> BoneSnapshots {
        let age = f64::from(entity.age);
        if let Some(factory) = &self.controller_factory {
            let owned_state;
            let geo_state = if let Some(existing) = entity.render_data(&geo_render_state_key()) {
                existing
            } else {
                owned_state = build_entity_geo_render_state(entity, self.animatable.as_ref());
                &owned_state
            };
            let is_moving = entity
                .living
                .is_some_and(|l| l.walk_animation_speed > 0.015);
            return drive_instance_controllers(
                DriveControllersArgs {
                    rt: self.rt(),
                    model,
                    instances: &self.instances,
                    instance_id: i64::from(entity.id),
                    factory,
                    animation_set_id: self.animation_set_id.as_deref(),
                    age_ticks: age,
                    partial_tick: entity.partial,
                    is_moving,
                    geo_state,
                },
                |mgr| {
                    self.rt()
                        .triggers()
                        .drain_entity_matching(entity.id, mgr, age);
                },
            );
        }
        pose_looping_animation(
            self.rt(),
            model,
            self.animation_set_id.as_deref(),
            self.default_animation.as_deref(),
            age,
        )
    }
}

fn build_entity_geo_render_state(
    entity: &mod_api::EntityRenderState,
    animatable: Option<&Arc<dyn Any + Send + Sync>>,
) -> GeoRenderState {
    let age = f64::from(entity.age);
    let mut state = GeoRenderState::new(age, entity.partial, 0);
    if let Some(animatable) = animatable {
        state.set_animatable(Arc::clone(animatable));
    }
    state.add_data(DataTickets::TICK, age);
    state.add_data(DataTickets::ENTITY_YAW, entity.yaw);
    state.add_data(DataTickets::ENTITY_PITCH, entity.pitch);
    state.add_data(DataTickets::POSITION, entity.position);
    if let Some(living) = entity.living {
        state.add_data(DataTickets::IS_MOVING, living.walk_animation_speed > 0.015);
        state.add_data(DataTickets::IS_DEAD_OR_DYING, living.death_time > 0.0);
        state.add_data(DataTickets::IS_BABY, living.is_baby);
        state.add_data(DataTickets::IS_IN_WATER, living.is_in_water);
        state.add_data(DataTickets::ENTITY_BODY_YAW, living.body_rot);
    }
    state
}

struct DriveControllersArgs<'a> {
    rt: &'a crate::GeckoLibRuntime,
    model: &'a BakedGeoModel,
    instances: &'a AnimatableInstanceCache,
    instance_id: i64,
    factory: &'a ControllerFactory,
    animation_set_id: Option<&'a str>,
    age_ticks: f64,
    partial_tick: f32,
    is_moving: bool,
    geo_state: &'a GeoRenderState,
}

fn drive_instance_controllers<D>(args: DriveControllersArgs<'_>, drain_triggers: D) -> BoneSnapshots
where
    D: FnOnce(&mut AnimatableManager),
{
    let anims = args
        .animation_set_id
        .and_then(|id| args.rt.cache().get_animations(id));
    let mgr_arc = args.instances.manager_for(args.instance_id, |mgr| {
        for c in (args.factory)() {
            mgr.add_controller(c);
        }
    });
    let mut snapshots = BoneSnapshots::from_model(args.model);
    let mut mgr = mgr_arc
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    drain_triggers(&mut mgr);
    let first_tick = mgr.mark_rendered_at(args.age_ticks);
    let age_seconds = args.age_ticks / 20.0;
    for controller in mgr.controllers_mut() {
        let state = controller.extract_state(
            args.age_ticks,
            first_tick,
            args.partial_tick,
            args.is_moving,
            args.geo_state,
            HashMap::new(),
            |name| anims.as_ref().and_then(|a| a.get(name).cloned()),
        );
        if let Some(cs) = state {
            AnimationProcessor::apply_controller_state_with_life_time(
                &cs,
                &mut snapshots,
                Some(age_seconds),
            );
        }
    }
    snapshots
}

fn pose_looping_animation(
    rt: &crate::GeckoLibRuntime,
    model: &BakedGeoModel,
    animation_set_id: Option<&str>,
    animation_name: Option<&str>,
    age_ticks: f64,
) -> BoneSnapshots {
    if let (Some(set_id), Some(anim_name)) = (animation_set_id, animation_name)
        && let Some(anims) = rt.cache().get_animations(set_id)
        && let Some(anim) = anims.get(anim_name)
    {
        let age_seconds = age_ticks / 20.0;
        let anim_time = if anim.length.is_finite() && anim.length > 0.0 {
            age_seconds.rem_euclid(anim.length)
        } else {
            age_seconds
        };
        let state = ControllerState {
            animation_point: crate::AnimationPoint::create(
                anim.clone(),
                None,
                crate::LoopType::Loop,
                anim_time,
            ),
            prev_animation_point: None,
            transition_time: -1.0,
            transition_ticks: 0,
            additive: false,
            easing_override: None,
            query_values: HashMap::new(),
        };
        let mut snapshots = BoneSnapshots::from_model(model);
        AnimationProcessor::apply_controller_state_with_life_time(
            &state,
            &mut snapshots,
            Some(age_seconds),
        );
        return snapshots;
    }
    BoneSnapshots::from_model(model)
}

impl mod_api::EntityRenderer for GeoEntityRenderer {
    fn submit(
        &self,
        entity: &mod_api::EntityRenderState,
        draw: &mut dyn BlockEntityDrawContext,
    ) -> Result<(), String> {
        let Some(model) = self.rt().cache().get_model(&self.model_id) else {
            return Ok(());
        };
        let snapshots = self.pose_for_entity(&model, entity);
        draw.push();
        draw.rotate_about([0.0, 1.0, 0.0], -entity.yaw, [0.0, 0.0, 0.0]);
        submit_geo_model(
            &model,
            &snapshots,
            &self.texture_sprite,
            self.tint_rgb,
            draw,
        );
        draw.pop();
        Ok(())
    }
}

/// Ready-to-use GeckoLib block-entity renderer helper for `Hooks::block_entity_submit`.
pub struct GeoBlockRenderer {
    model_id: String,
    texture_sprite: String,
    animation_set_id: Option<String>,
    default_animation: Option<String>,
    controller_factory: Option<ControllerFactory>,
    animatable: Option<Arc<dyn Any + Send + Sync>>,
    instances: Arc<AnimatableInstanceCache>,
    runtime: Option<Arc<crate::GeckoLibRuntime>>,
    tint_rgb: u32,
}

impl GeoBlockRenderer {
    pub fn new(model_id: impl Into<String>, texture_sprite: impl Into<String>) -> Self {
        Self::new_with_runtime(None, model_id, texture_sprite)
    }

    fn new_with_runtime(
        runtime: Option<Arc<crate::GeckoLibRuntime>>,
        model_id: impl Into<String>,
        texture_sprite: impl Into<String>,
    ) -> Self {
        let instances = Arc::new(AnimatableInstanceCache::new());
        resolve_runtime(&runtime).register_instance_cache(&instances);
        Self {
            model_id: model_id.into(),
            texture_sprite: texture_sprite.into(),
            animation_set_id: None,
            default_animation: None,
            controller_factory: None,
            animatable: None,
            instances,
            runtime,
            tint_rgb: 0x00FF_FFFF,
        }
    }

    fn rt(&self) -> &crate::GeckoLibRuntime {
        resolve_runtime(&self.runtime)
    }

    pub fn with_animation(
        mut self,
        animation_set_id: impl Into<String>,
        animation_name: impl Into<String>,
    ) -> Self {
        self.animation_set_id = Some(animation_set_id.into());
        self.default_animation = Some(animation_name.into());
        self
    }

    /// Attach an animation set and controller factory so each block position drives its own
    /// [`AnimatableManager`] and receives synced [`crate::network::BlockEntityAnimTriggerPayload`]s.
    pub fn with_controllers<F>(mut self, animation_set_id: impl Into<String>, factory: F) -> Self
    where
        F: Fn() -> Vec<AnimationController> + Send + Sync + 'static,
    {
        self.animation_set_id = Some(animation_set_id.into());
        self.controller_factory = Some(Arc::new(factory));
        self
    }

    /// Attach the animatable this renderer animates, so controller state handlers and keyframe
    /// handlers read it through [`AnimationTest::animatable`](crate::AnimationTest::animatable)
    /// and [`GeoRenderState::animatable`].
    pub fn with_animatable<A: Send + Sync + 'static>(mut self, animatable: Arc<A>) -> Self {
        self.animatable = Some(animatable);
        self
    }

    /// Pose and submit the animated block entity model into `draw`.
    pub fn submit(&self, age_ticks: f64, partial_tick: f32, draw: &mut dyn BlockEntityDrawContext) {
        self.submit_at([0, 0, 0], age_ticks, partial_tick, draw);
    }

    /// Pose and submit the animated block entity at `pos`, driving per-position controllers and
    /// draining any synced block-entity trigger payloads.
    pub fn submit_at(
        &self,
        pos: [i32; 3],
        age_ticks: f64,
        partial_tick: f32,
        draw: &mut dyn BlockEntityDrawContext,
    ) {
        let Some(model) = self.rt().cache().get_model(&self.model_id) else {
            return;
        };
        let snapshots = if let Some(factory) = &self.controller_factory {
            let mut geo_state = GeoRenderState::new(age_ticks, partial_tick, 0);
            if let Some(animatable) = &self.animatable {
                geo_state.set_animatable(Arc::clone(animatable));
            }
            geo_state.add_data(DataTickets::TICK, age_ticks);
            geo_state.add_data(
                DataTickets::POSITION,
                [f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])],
            );
            drive_instance_controllers(
                DriveControllersArgs {
                    rt: self.rt(),
                    model: &model,
                    instances: &self.instances,
                    instance_id: pack_block_pos(pos),
                    factory,
                    animation_set_id: self.animation_set_id.as_deref(),
                    age_ticks,
                    partial_tick,
                    is_moving: false,
                    geo_state: &geo_state,
                },
                |mgr| {
                    self.rt().triggers().drain_block_entity(pos, mgr, age_ticks);
                },
            )
        } else {
            pose_looping_animation(
                self.rt(),
                &model,
                self.animation_set_id.as_deref(),
                self.default_animation.as_deref(),
                age_ticks,
            )
        };
        draw.push();
        draw.translate([0.5, 0.0, 0.5]);
        submit_geo_model(
            &model,
            &snapshots,
            &self.texture_sprite,
            self.tint_rgb,
            draw,
        );
        draw.pop();
    }
}

fn pack_block_pos(pos: [i32; 3]) -> i64 {
    let x = i64::from(pos[0]) & 0x03FF_FFFF;
    let z = i64::from(pos[2]) & 0x03FF_FFFF;
    let y = i64::from(pos[1]) & 0x0FFF;
    (x << 38) | (z << 12) | y
}

/// Ready-to-register [`mod_api::SpecialModelRenderer`] for a GeckoLib animated item (wired to P3
/// `SpecialModelContext` & optional `EntityRef` holder, and P4 `StackAnimatableIdComponent`).
pub struct GeoItemRenderer {
    model: Arc<BakedGeoModel>,
    baked: BakedSpecialGeoModel,
    animation_set_id: Option<String>,
    default_animation: Option<String>,
    syncable_id: Option<String>,
    controller_factory: Option<ControllerFactory>,
    animatable: Option<Arc<dyn Any + Send + Sync>>,
    instances: Arc<AnimatableInstanceCache>,
    runtime: Option<Arc<crate::GeckoLibRuntime>>,
}

impl GeoItemRenderer {
    /// Bake a GeckoLib model against `bake_ctx` for use as a `minecraft:special` item model.
    pub fn bake(
        model: Arc<BakedGeoModel>,
        texture_sprite: &str,
        animation_set_id: Option<String>,
        default_animation: Option<String>,
        bake_ctx: &dyn SpecialModelBakeContext,
    ) -> Result<Self, String> {
        let baked = BakedSpecialGeoModel::bake(&model, texture_sprite, bake_ctx)?;
        let instances = Arc::new(AnimatableInstanceCache::new());
        crate::runtime().register_instance_cache(&instances);
        Ok(Self {
            model,
            baked,
            animation_set_id,
            default_animation,
            syncable_id: None,
            controller_factory: None,
            animatable: None,
            instances,
            runtime: None,
        })
    }

    fn rt(&self) -> &crate::GeckoLibRuntime {
        resolve_runtime(&self.runtime)
    }

    /// Set the singleton syncable ID used to match [`crate::network::SingletonAnimTriggerPayload`]s.
    pub fn with_syncable_id(mut self, syncable_id: impl Into<String>) -> Self {
        self.syncable_id = Some(syncable_id.into());
        self
    }

    /// Attach a controller factory so each stack (keyed by `StackAnimatableIdComponent`, falling
    /// back to the holder's entity ID) drives its own [`AnimatableManager`].
    pub fn with_controllers<F>(mut self, factory: F) -> Self
    where
        F: Fn() -> Vec<AnimationController> + Send + Sync + 'static,
    {
        self.controller_factory = Some(Arc::new(factory));
        self
    }

    /// Attach the animatable this renderer animates, so controller state handlers and keyframe
    /// handlers read it through [`AnimationTest::animatable`](crate::AnimationTest::animatable)
    /// and [`GeoRenderState::animatable`].
    pub fn with_animatable<A: Send + Sync + 'static>(mut self, animatable: Arc<A>) -> Self {
        self.animatable = Some(animatable);
        self
    }

    fn pose_for_stack(
        &self,
        argument: &(Option<i64>, Option<mod_api::EntityRef>),
        age: f64,
        partial_tick: f32,
    ) -> BoneSnapshots {
        let instance_id = argument
            .0
            .or_else(|| argument.1.map(|holder| i64::from(holder.id())))
            .unwrap_or(0);
        if let Some(factory) = &self.controller_factory {
            let mut geo_state = GeoRenderState::new(age, partial_tick, 0);
            if let Some(animatable) = &self.animatable {
                geo_state.set_animatable(Arc::clone(animatable));
            }
            geo_state.add_data(DataTickets::TICK, age);
            return drive_instance_controllers(
                DriveControllersArgs {
                    rt: self.rt(),
                    model: &self.model,
                    instances: &self.instances,
                    instance_id,
                    factory,
                    animation_set_id: self.animation_set_id.as_deref(),
                    age_ticks: age,
                    partial_tick,
                    is_moving: false,
                    geo_state: &geo_state,
                },
                |mgr| {
                    if let Some(sync_id) = &self.syncable_id {
                        self.rt()
                            .triggers()
                            .drain_singleton(sync_id, instance_id, mgr, age);
                    }
                },
            );
        }
        pose_looping_animation(
            self.rt(),
            &self.model,
            self.animation_set_id.as_deref(),
            self.default_animation.as_deref(),
            age,
        )
    }
}

impl mod_api::SpecialModelRenderer for GeoItemRenderer {
    type Argument = (Option<i64>, Option<mod_api::EntityRef>);

    fn extract_argument(
        &self,
        _host: &dyn mod_api::ClientHost,
        stack: &mod_api::SpecialModelStack<'_>,
        context: &mod_api::SpecialModelContext,
    ) -> Self::Argument {
        let anim_id = stack.get(&crate::StackAnimatableIdComponent);
        (anim_id, context.holder)
    }

    fn submit(
        &self,
        argument: &Self::Argument,
        context: &mod_api::SpecialModelContext,
        collector: &mut SpecialModelCollector<'_>,
    ) -> Result<(), String> {
        let age = context.game_time.unwrap_or(0) as f64 + f64::from(context.partial_tick);
        let snapshots = self.pose_for_stack(argument, age, context.partial_tick);
        self.baked.submit(
            &self.model,
            &snapshots,
            SpecialModelTints::Untinted,
            SpecialModelSubmitOptions::default(),
            collector,
        )
    }
}

/// Decoded subset of vanilla's `minecraft:equippable` component used by
/// `HumanoidArmorLayer.shouldRender(equippable, slot)` and GeckoLib's `StackForRender.find`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EquippableData {
    pub(crate) slot: String,
    pub(crate) asset_id: Option<String>,
}

pub(crate) struct EquippableComponent;

impl mod_api::Component for EquippableComponent {
    type Value = EquippableData;

    fn id(&self) -> &str {
        "minecraft:equippable"
    }

    fn decode(&self, value: &mod_api::Tag) -> Option<Self::Value> {
        let mod_api::Tag::Compound(map) = value else {
            return None;
        };
        let slot = match map.get(&mod_api::JavaString::from("slot")) {
            Some(mod_api::Tag::String(s)) => s.to_string().ok()?,
            _ => return None,
        };
        let asset_id = match map.get(&mod_api::JavaString::from("asset_id")) {
            Some(mod_api::Tag::String(s)) => s.to_string().ok(),
            _ => None,
        };
        Some(EquippableData { slot, asset_id })
    }

    fn encode(&self, value: Self::Value) -> mod_api::Tag {
        let mut map = mod_api::Compound::new();
        map.insert(
            mod_api::JavaString::from("slot"),
            mod_api::Tag::String(mod_api::JavaString::from(value.slot.as_str())),
        );
        if let Some(asset_id) = value.asset_id {
            map.insert(
                mod_api::JavaString::from("asset_id"),
                mod_api::Tag::String(mod_api::JavaString::from(asset_id.as_str())),
            );
        }
        mod_api::Tag::Compound(map)
    }
}

/// Resolve the effective `minecraft:equippable` component for `stack`: explicit removal
/// (`!minecraft:equippable`) yields `None`, explicit patch override wins, otherwise falls back
/// to the item's default component cached on `default_components_bound`.
fn effective_equippable(
    rt: &crate::GeckoLibRuntime,
    stack: &mod_api::ItemStack,
) -> Option<EquippableData> {
    use mod_api::Component;
    if let Some(components) = stack.components() {
        let patch = components.as_nbt();
        if patch.contains_key(&mod_api::JavaString::from("!minecraft:equippable")) {
            return None;
        }
        if let Some(tag) = patch.get(&mod_api::JavaString::from("minecraft:equippable")) {
            return EquippableComponent.decode(tag);
        }
    }
    rt.default_equippable(stack.item())
}

/// Vanilla `HumanoidArmorLayer.shouldRender(equippable, slot)` gate mirrored by GeckoLib's
/// `GeoArmorRenderer.StackForRender.find`: requires effective `minecraft:equippable` (item
/// default plus patch) with a matching equipment slot name (`head`/`chest`/`legs`/`feet`) and
/// a non-empty `asset_id`.
fn slot_matches_equippable(
    rt: &crate::GeckoLibRuntime,
    stack: &mod_api::ItemStack,
    slot: ArmorLayerSlot,
) -> bool {
    let Some(eq) = effective_equippable(rt, stack) else {
        return false;
    };
    let expected = match slot {
        ArmorLayerSlot::Head => "head",
        ArmorLayerSlot::Chest => "chest",
        ArmorLayerSlot::Legs => "legs",
        ArmorLayerSlot::Feet => "feet",
    };
    eq.slot == expected && eq.asset_id.as_deref().is_some_and(|id| !id.is_empty())
}

/// Delegate every hidden stock armour pass (`Base`, `Glint`, `Trim`) for `slot`.
///
/// Passes the registrant did not hide already drew on the stock path and return `Err`, which is
/// intentionally ignored so fallback neither drops vanilla glint/trim nor spams a per-frame warn.
fn draw_stock_fallback(slot: ArmorLayerSlot, stock: &mut dyn mod_api::StockLayerDraw) {
    for pass in [
        mod_api::ArmorLayerPass::Base,
        mod_api::ArmorLayerPass::Glint,
        mod_api::ArmorLayerPass::Trim,
    ] {
        let _ = stock.draw_stock_layer(mod_api::StockLayer::Armor(slot, pass));
    }
}

/// Item-driven GeckoLib armour render layer.
///
/// Register with `Hooks::register_entity_layers` alongside hiding
/// `StockLayer::Armor(slot, Base | Glint | Trim)` for the target entity types. When an entity
/// wears `item` in `slot` with a matching `minecraft:equippable` component (`slot` + `asset_id`),
/// this layer draws the GeckoLib armour model; otherwise it delegates all hidden stock armour
/// passes (`Base`, `Glint`, `Trim`) so vanilla armour keeps its base texture, enchantment glint,
/// and armour trim.
pub struct GeoArmorLayer {
    slot: ArmorLayerSlot,
    item: mod_api::ItemKey,
    model_id: String,
    texture_sprite: String,
    animation_set_id: Option<String>,
    default_animation: Option<String>,
    controller_factory: Option<ControllerFactory>,
    animatable: Option<Arc<dyn Any + Send + Sync>>,
    instances: Arc<AnimatableInstanceCache>,
    runtime: Option<Arc<crate::GeckoLibRuntime>>,
    tint_rgb: u32,
}

impl GeoArmorLayer {
    /// The layer's item default `minecraft:equippable` is read when item defaults are bound
    /// (`default_components_bound`), so build the layer in a setup hook such as
    /// `register_entity_layers`; one built after the last bind draws the stock armour until the
    /// next bind (a resource reload).
    pub fn new(
        slot: ArmorLayerSlot,
        item: mod_api::ItemKey,
        model_id: impl Into<String>,
        texture_sprite: impl Into<String>,
    ) -> Self {
        Self::new_with_runtime(None, slot, item, model_id, texture_sprite)
    }

    fn new_with_runtime(
        runtime: Option<Arc<crate::GeckoLibRuntime>>,
        slot: ArmorLayerSlot,
        item: mod_api::ItemKey,
        model_id: impl Into<String>,
        texture_sprite: impl Into<String>,
    ) -> Self {
        let instances = Arc::new(AnimatableInstanceCache::new());
        let rt = resolve_runtime(&runtime);
        rt.register_instance_cache(&instances);
        rt.register_armor_item(item);
        Self {
            slot,
            item,
            model_id: model_id.into(),
            texture_sprite: texture_sprite.into(),
            animation_set_id: None,
            default_animation: None,
            controller_factory: None,
            animatable: None,
            instances,
            runtime,
            tint_rgb: 0x00FF_FFFF,
        }
    }

    fn rt(&self) -> &crate::GeckoLibRuntime {
        resolve_runtime(&self.runtime)
    }

    pub fn with_animation(
        mut self,
        animation_set_id: impl Into<String>,
        animation_name: impl Into<String>,
    ) -> Self {
        self.animation_set_id = Some(animation_set_id.into());
        self.default_animation = Some(animation_name.into());
        self
    }

    /// Attach an animation set and controller factory so each worn armour stack (keyed by
    /// `StackAnimatableIdComponent`, falling back to the wearer's entity ID) drives its own
    /// [`AnimatableManager`].
    pub fn with_controllers<F>(mut self, animation_set_id: impl Into<String>, factory: F) -> Self
    where
        F: Fn() -> Vec<AnimationController> + Send + Sync + 'static,
    {
        self.animation_set_id = Some(animation_set_id.into());
        self.controller_factory = Some(Arc::new(factory));
        self
    }

    /// Attach the animatable this renderer animates, so controller state handlers and keyframe
    /// handlers read it through [`AnimationTest::animatable`](crate::AnimationTest::animatable)
    /// and [`GeoRenderState::animatable`].
    pub fn with_animatable<A: Send + Sync + 'static>(mut self, animatable: Arc<A>) -> Self {
        self.animatable = Some(animatable);
        self
    }

    pub fn with_tint(mut self, tint_rgb: u32) -> Self {
        self.tint_rgb = tint_rgb;
        self
    }
}

impl mod_api::EntityRenderLayer for GeoArmorLayer {
    fn submit(
        &self,
        entity: &mod_api::EntityRenderState,
        model: Option<&dyn FrameModel>,
        draw: &mut dyn BlockEntityDrawContext,
        stock: &mut dyn mod_api::StockLayerDraw,
    ) -> Result<(), String> {
        let Some(worn) = entity.worn_equipment(self.slot) else {
            return Ok(());
        };
        if worn.item() != self.item || !slot_matches_equippable(self.rt(), worn, self.slot) {
            draw_stock_fallback(self.slot, stock);
            return Ok(());
        }
        let Some(geo_model) = self.rt().cache().get_model(&self.model_id) else {
            draw_stock_fallback(self.slot, stock);
            return Ok(());
        };
        let age = f64::from(entity.age);
        let mut snapshots = if let Some(factory) = &self.controller_factory {
            let instance_id = worn
                .get(&crate::StackAnimatableIdComponent)
                .unwrap_or_else(|| i64::from(entity.id));
            let geo_state = build_entity_geo_render_state(entity, self.animatable.as_ref());
            let is_moving = entity
                .living
                .is_some_and(|l| l.walk_animation_speed > 0.015);
            drive_instance_controllers(
                DriveControllersArgs {
                    rt: self.rt(),
                    model: &geo_model,
                    instances: &self.instances,
                    instance_id,
                    factory,
                    animation_set_id: self.animation_set_id.as_deref(),
                    age_ticks: age,
                    partial_tick: entity.partial,
                    is_moving,
                    geo_state: &geo_state,
                },
                |mgr| {
                    self.rt()
                        .triggers()
                        .drain_entity_matching(entity.id, mgr, age);
                },
            )
        } else {
            pose_looping_animation(
                self.rt(),
                &geo_model,
                self.animation_set_id.as_deref(),
                self.default_animation.as_deref(),
                age,
            )
        };
        if let Some(body) = model {
            sync_armor_bones_to_humanoid(self.slot, body, &mut snapshots);
        }
        submit_armor_slot(
            &geo_model,
            self.slot,
            &snapshots,
            &self.texture_sprite,
            self.tint_rgb,
            draw,
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loading::{parse_animations_json, parse_geometry_json};
    use std::sync::Arc;

    #[test]
    fn pose_looping_animation_converts_ticks_to_seconds_and_handles_molang_infinite_length() {
        let model = parse_geometry_json(
            r#"{
              "format_version": "1.12.0",
              "minecraft:geometry": [{
                "description": { "identifier": "geometry.t", "texture_width": 16, "texture_height": 16 },
                "bones": [{ "name": "wing", "pivot": [0, 0, 0], "cubes": [] }]
              }]
            }"#,
        )
        .unwrap();
        let anims = parse_animations_json(
            r#"{
              "format_version": "1.8.0",
              "animations": {
                "flap": {
                  "loop": true,
                  "bones": {
                    "wing": { "rotation": [0, 0, "math.sin(query.anim_time * 360) * 90"] }
                  }
                }
              }
            }"#,
        )
        .unwrap();
        assert_eq!(anims.get("flap").unwrap().length, f64::MAX);
        let rt = crate::GeckoLibRuntime::new();
        rt.cache()
            .insert_animations("test:molang_flap", Arc::new(anims));

        // 5 ticks = 0.25s -> sin(90 deg) * 90 deg = +90 deg (+PI/2 rad).
        let at_quarter =
            pose_looping_animation(&rt, &model, Some("test:molang_flap"), Some("flap"), 5.0);
        let z_quarter = at_quarter.get("wing").unwrap().rotation.z;
        assert!(
            (z_quarter - std::f32::consts::FRAC_PI_2).abs() < 1e-4,
            "expected +PI/2 rad at 5 ticks (0.25s), got {z_quarter}"
        );

        // 15 ticks = 0.75s -> sin(270 deg) * 90 deg = -90 deg (-PI/2 rad).
        let at_three_quarters =
            pose_looping_animation(&rt, &model, Some("test:molang_flap"), Some("flap"), 15.0);
        let z_three_quarters = at_three_quarters.get("wing").unwrap().rotation.z;
        assert!(
            (z_three_quarters + std::f32::consts::FRAC_PI_2).abs() < 1e-4,
            "expected -PI/2 rad at 15 ticks (0.75s), got {z_three_quarters}"
        );
    }

    #[test]
    fn bone_translation_negates_x_in_both_draw_and_matrix_paths() {
        let model = parse_geometry_json(
            r#"{
              "format_version": "1.12.0",
              "minecraft:geometry": [{
                "description": { "identifier": "geometry.tx" },
                "bones": [{ "name": "arm", "pivot": [0, 0, 0], "cubes": [] }]
              }]
            }"#,
        )
        .unwrap();
        let anims = parse_animations_json(
            r#"{
              "format_version": "1.8.0",
              "animations": {
                "shift": {
                  "loop": true,
                  "animation_length": 1.0,
                  "bones": {
                    "arm": { "position": [8, 4, 2] }
                  }
                }
              }
            }"#,
        )
        .unwrap();
        let rt = crate::GeckoLibRuntime::new();
        rt.cache()
            .insert_animations("test:negate_x", Arc::new(anims));

        let snapshots =
            pose_looping_animation(&rt, &model, Some("test:negate_x"), Some("shift"), 5.0);
        let bone = model.get_bone("arm").unwrap();
        let snap = snapshots.get("arm").unwrap();

        let mat = bone_local_matrix(bone, Some(snap));
        let col3 = mat.w_axis;
        assert!(
            (col3.x - (-0.5)).abs() < 1e-5,
            "expected -8/16, got {}",
            col3.x
        );
        assert!(
            (col3.y - 0.25).abs() < 1e-5,
            "expected +4/16, got {}",
            col3.y
        );
        assert!(
            (col3.z - 0.125).abs() < 1e-5,
            "expected +2/16, got {}",
            col3.z
        );
    }

    #[test]
    fn entity_renderer_drives_controller_and_applies_synced_triggers() {
        use crate::RawAnimation;
        let model = parse_geometry_json(
            r#"{
              "format_version": "1.12.0",
              "minecraft:geometry": [{
                "description": { "identifier": "geometry.ctrl" },
                "bones": [{ "name": "wing", "pivot": [0, 0, 0], "cubes": [] }]
              }]
            }"#,
        )
        .unwrap();
        let anims = parse_animations_json(
            r#"{
              "format_version": "1.8.0",
              "animations": {
                "idle": {
                  "loop": true,
                  "animation_length": 1.0,
                  "bones": { "wing": { "position": { "0.0": [0, 0, 0], "1.0": [16, 0, 0] } } }
                },
                "strike": {
                  "animation_length": 1.0,
                  "bones": { "wing": { "position": [0, 16, 0] } }
                }
              }
            }"#,
        )
        .unwrap();
        let rt = Arc::new(crate::GeckoLibRuntime::new());
        rt.cache()
            .insert_animations("test:ctrl_set", Arc::new(anims));

        let renderer = GeoEntityRenderer::new_with_runtime(
            Some(Arc::clone(&rt)),
            "test:ctrl_model",
            "minecraft:block/stone",
        )
        .with_controllers("test:ctrl_set", || {
            vec![
                AnimationController::new("main", 0, |test| {
                    test.set_and_continue(RawAnimation::begin().then_loop("idle"))
                })
                .triggerable_anim("strike", RawAnimation::begin().then_play("strike")),
            ]
        });

        let factory = renderer.controller_factory.as_ref().unwrap();
        let geo0 = GeoRenderState::new(0.0, 0.0, 0);
        let s0 = drive_instance_controllers(
            DriveControllersArgs {
                rt: &rt,
                model: &model,
                instances: &renderer.instances,
                instance_id: 77,
                factory,
                animation_set_id: renderer.animation_set_id.as_deref(),
                age_ticks: 0.0,
                partial_tick: 0.0,
                is_moving: false,
                geo_state: &geo0,
            },
            |mgr| rt.triggers().drain_entity(77, mgr, 0.0),
        );
        let geo1 = GeoRenderState::new(10.0, 0.0, 0);
        let s1 = drive_instance_controllers(
            DriveControllersArgs {
                rt: &rt,
                model: &model,
                instances: &renderer.instances,
                instance_id: 77,
                factory,
                animation_set_id: renderer.animation_set_id.as_deref(),
                age_ticks: 10.0,
                partial_tick: 0.0,
                is_moving: false,
                geo_state: &geo1,
            },
            |mgr| rt.triggers().drain_entity(77, mgr, 10.0),
        );
        assert!(
            s1.get("wing").unwrap().translation.x > s0.get("wing").unwrap().translation.x + 1.0,
            "controller should advance bone pose across ticks: {:?} -> {:?}",
            s0.get("wing").unwrap().translation,
            s1.get("wing").unwrap().translation,
        );

        // Queue a synced trigger payload for entity 77 and verify next frame plays "strike".
        rt.triggers().push_entity(
            77,
            crate::network::PendingAnimCommand::Trigger {
                controller_name: Some("main".into()),
                anim_name: "strike".into(),
            },
        );
        let geo2 = GeoRenderState::new(11.0, 0.0, 0);
        let s2 = drive_instance_controllers(
            DriveControllersArgs {
                rt: &rt,
                model: &model,
                instances: &renderer.instances,
                instance_id: 77,
                factory,
                animation_set_id: renderer.animation_set_id.as_deref(),
                age_ticks: 11.0,
                partial_tick: 0.0,
                is_moving: false,
                geo_state: &geo2,
            },
            |mgr| rt.triggers().drain_entity(77, mgr, 11.0),
        );
        assert!(
            (s2.get("wing").unwrap().translation.y - 16.0).abs() < 1e-3,
            "triggered animation should move wing.y to 16, got {:?}",
            s2.get("wing").unwrap().translation,
        );
    }

    #[test]
    fn item_renderer_uses_stack_argument_for_independent_instances() {
        use crate::{PlayState, RawAnimation};
        let model = Arc::new(
            parse_geometry_json(
                r#"{
                  "format_version": "1.12.0",
                  "minecraft:geometry": [{
                    "description": { "identifier": "geometry.wand" },
                    "bones": [{ "name": "tip", "pivot": [0, 0, 0], "cubes": [] }]
                  }]
                }"#,
            )
            .unwrap(),
        );
        let anims = parse_animations_json(
            r#"{
              "format_version": "1.8.0",
              "animations": {
                "cast": {
                  "animation_length": 1.0,
                  "bones": { "tip": { "position": [0, 12, 0] } }
                }
              }
            }"#,
        )
        .unwrap();
        let rt = Arc::new(crate::GeckoLibRuntime::new());
        rt.cache()
            .insert_animations("test:wand_anims", Arc::new(anims));

        let renderer = GeoItemRenderer {
            model: Arc::clone(&model),
            baked: BakedSpecialGeoModel {
                bone_geometries: HashMap::new(),
            },
            animation_set_id: Some("test:wand_anims".into()),
            default_animation: None,
            syncable_id: Some("mymod:wand".into()),
            controller_factory: Some(Arc::new(|| {
                vec![
                    AnimationController::new("use", 0, |_| PlayState::Stop)
                        .triggerable_anim("cast", RawAnimation::begin().then_play("cast")),
                ]
            })),
            animatable: None,
            instances: Arc::new(AnimatableInstanceCache::new()),
            runtime: Some(Arc::clone(&rt)),
        };

        // Trigger only stack #101, not stack #202.
        rt.triggers().push_singleton(
            "mymod:wand".into(),
            101,
            crate::network::PendingAnimCommand::Trigger {
                controller_name: Some("use".into()),
                anim_name: "cast".into(),
            },
        );
        let s101 = renderer.pose_for_stack(&(Some(101), None), 10.0, 0.0);
        let s202 = renderer.pose_for_stack(&(Some(202), None), 10.0, 0.0);
        assert!((s101.get("tip").unwrap().translation.y - 12.0).abs() < 1e-3);
        assert!(s202.get("tip").unwrap().translation.y.abs() < 1e-3);
    }

    #[test]
    fn geo_armor_layer_is_item_driven_by_worn_equipment() {
        use mod_api::{ArmorLayerPass, EntityRenderLayer, StockLayer, StockLayerDraw};

        #[derive(Default)]
        struct CountingDraw {
            quads: usize,
        }
        impl BlockEntityDrawContext for CountingDraw {
            fn push(&mut self) {}
            fn pop(&mut self) {}
            fn translate(&mut self, _by: [f32; 3]) {}
            fn rotate_about(&mut self, _axis: [f32; 3], _degrees: f32, _pivot: [f32; 3]) {}
            fn scale(&mut self, _by: [f32; 3]) {}
            fn quad(
                &mut self,
                _sprite: &str,
                _corners: [[f32; 3]; 4],
                _uv: [f32; 4],
                _tint: u32,
            ) -> bool {
                self.quads += 1;
                true
            }
        }

        struct CountingStock {
            hidden: Vec<StockLayer>,
            drawn: Vec<StockLayer>,
        }
        impl CountingStock {
            fn hiding_all(slot: ArmorLayerSlot) -> Self {
                Self {
                    hidden: vec![
                        StockLayer::Armor(slot, ArmorLayerPass::Base),
                        StockLayer::Armor(slot, ArmorLayerPass::Glint),
                        StockLayer::Armor(slot, ArmorLayerPass::Trim),
                    ],
                    drawn: Vec::new(),
                }
            }
        }
        impl StockLayerDraw for CountingStock {
            fn draw_stock_layer(&mut self, layer: StockLayer) -> Result<(), String> {
                if !self.hidden.contains(&layer) {
                    return Err(format!("{layer:?} is not hidden"));
                }
                self.drawn.push(layer);
                Ok(())
            }
        }

        let armor_model = parse_geometry_json(
            r#"{
              "format_version": "1.12.0",
              "minecraft:geometry": [{
                "description": { "identifier": "geometry.dragon_armor", "texture_width": 64, "texture_height": 32 },
                "bones": [{
                  "name": "armorBody",
                  "pivot": [0, 24, 0],
                  "cubes": [{ "origin": [-4, 12, -2], "size": [8, 12, 4], "uv": [16, 16] }]
                }]
              }]
            }"#,
        )
        .unwrap();
        let rt = Arc::new(crate::GeckoLibRuntime::new());
        rt.cache()
            .insert_model("mymod:armor/dragon_armor", Arc::new(armor_model));

        let dragon_chest = mod_api::__private::parts_installation::item_key(42);
        let iron_chest = mod_api::__private::parts_installation::item_key(7);
        let layer = GeoArmorLayer::new_with_runtime(
            Some(Arc::clone(&rt)),
            ArmorLayerSlot::Chest,
            dragon_chest,
            "mymod:armor/dragon_armor",
            "mymod:armor/dragon_armor",
        );

        let with_equippable = |key, slot: &str, asset: Option<&str>| -> mod_api::ItemStack {
            let mut stack = mod_api::ItemStack::of(key);
            stack
                .set(
                    &EquippableComponent,
                    EquippableData {
                        slot: slot.to_owned(),
                        asset_id: asset.map(str::to_owned),
                    },
                )
                .unwrap();
            stack
        };

        let make_state = |chest: Option<mod_api::ItemStack>| -> mod_api::EntityRenderState {
            let equipment = chest.map(|s| Box::new([None, Some(s), None, None]));
            mod_api::__private::built::EntityRenderState {
                id: 5,
                partial: 0.0,
                age: 10.0,
                yaw: 0.0,
                pitch: 0.0,
                position: [0.0; 3],
                size: [0.6, 1.8],
                eye_height: 1.62,
                distance_to_camera_sq: 1.0,
                living: None,
                tnt_fuse: None,
                orb_value: None,
                painting: None,
                item_frame: None,
                attachments: None,
                equipment,
            }
            .into()
        };

        // 1. Wearing matching GeckoLib chestplate with valid equippable -> draws GeckoLib, skips stock.
        let matching_stack = with_equippable(dragon_chest, "chest", Some("mymod:dragon"));
        let mut draw = CountingDraw::default();
        let mut stock = CountingStock::hiding_all(ArmorLayerSlot::Chest);
        layer
            .submit(
                &make_state(Some(matching_stack)),
                None,
                &mut draw,
                &mut stock,
            )
            .unwrap();
        assert!(
            draw.quads > 0,
            "matching worn item with valid equippable must draw GeckoLib armour"
        );
        assert!(
            stock.drawn.is_empty(),
            "matching worn item must not draw stock armour"
        );

        // 2. Wearing matching item WITHOUT equippable, with WRONG slot, or with NO asset_id ->
        //    falls back to stock (Base, Glint, Trim), mirroring GeckoLib's StackForRender.find.
        for (label, bad_stack) in [
            ("missing equippable", mod_api::ItemStack::of(dragon_chest)),
            (
                "wrong equippable slot",
                with_equippable(dragon_chest, "head", Some("mymod:dragon")),
            ),
            (
                "missing asset_id",
                with_equippable(dragon_chest, "chest", None),
            ),
        ] {
            let mut draw_bad = CountingDraw::default();
            let mut stock_bad = CountingStock::hiding_all(ArmorLayerSlot::Chest);
            layer
                .submit(
                    &make_state(Some(bad_stack)),
                    None,
                    &mut draw_bad,
                    &mut stock_bad,
                )
                .unwrap();
            assert_eq!(draw_bad.quads, 0, "{label}: must not draw GeckoLib armour");
            assert_eq!(
                stock_bad.drawn,
                vec![
                    StockLayer::Armor(ArmorLayerSlot::Chest, ArmorLayerPass::Base),
                    StockLayer::Armor(ArmorLayerSlot::Chest, ArmorLayerPass::Glint),
                    StockLayer::Armor(ArmorLayerSlot::Chest, ArmorLayerPass::Trim),
                ],
                "{label}: must delegate Base, Glint, Trim to stock"
            );
        }

        // 3. Wearing an ordinary chestplate when only Base+Glint were hidden -> delegates Base+Glint
        //    and ignores unhidden Trim without returning Err (no per-frame warn spam).
        let iron_stack = with_equippable(iron_chest, "chest", Some("minecraft:iron"));
        let mut draw2 = CountingDraw::default();
        let mut stock2 = CountingStock {
            hidden: vec![
                StockLayer::Armor(ArmorLayerSlot::Chest, ArmorLayerPass::Base),
                StockLayer::Armor(ArmorLayerSlot::Chest, ArmorLayerPass::Glint),
            ],
            drawn: Vec::new(),
        };
        layer
            .submit(&make_state(Some(iron_stack)), None, &mut draw2, &mut stock2)
            .unwrap();
        assert_eq!(draw2.quads, 0);
        assert_eq!(
            stock2.drawn,
            vec![
                StockLayer::Armor(ArmorLayerSlot::Chest, ArmorLayerPass::Base),
                StockLayer::Armor(ArmorLayerSlot::Chest, ArmorLayerPass::Glint),
            ]
        );

        // 4. Wearing nothing in chest slot -> draws neither GeckoLib nor stock armour.
        let mut draw3 = CountingDraw::default();
        let mut stock3 = CountingStock::hiding_all(ArmorLayerSlot::Chest);
        layer
            .submit(&make_state(None), None, &mut draw3, &mut stock3)
            .unwrap();
        assert_eq!(draw3.quads, 0);
        assert!(stock3.drawn.is_empty());

        // 5. Real vanilla armour stack whose `minecraft:equippable` lives ONLY in item defaults
        //    (not patched by hand onto the ItemStack): once defaults are bound, the plain stack
        //    draws GeckoLib armour, and an explicit `!minecraft:equippable` removal suppresses it.
        let vanilla_chest = mod_api::__private::parts_installation::item_key(99);
        let vanilla_layer = GeoArmorLayer::new_with_runtime(
            Some(Arc::clone(&rt)),
            ArmorLayerSlot::Chest,
            vanilla_chest,
            "mymod:armor/dragon_armor",
            "mymod:armor/dragon_armor",
        );
        rt.refresh_armor_defaults_with(|item| {
            (item == vanilla_chest).then(|| {
                use mod_api::Component;
                EquippableComponent.encode(EquippableData {
                    slot: "chest".to_owned(),
                    asset_id: Some("minecraft:iron".to_owned()),
                })
            })
        });
        let plain_vanilla_stack = mod_api::ItemStack::of(vanilla_chest);
        assert!(plain_vanilla_stack.components().is_none());
        let mut draw_vanilla = CountingDraw::default();
        let mut stock_vanilla = CountingStock::hiding_all(ArmorLayerSlot::Chest);
        vanilla_layer
            .submit(
                &make_state(Some(plain_vanilla_stack)),
                None,
                &mut draw_vanilla,
                &mut stock_vanilla,
            )
            .unwrap();
        assert!(
            draw_vanilla.quads > 0,
            "plain armour stack with default minecraft:equippable must draw GeckoLib armour"
        );
        assert!(stock_vanilla.drawn.is_empty());

        // Explicitly removing `minecraft:equippable` (`!minecraft:equippable`) overrides the default.
        let mut stripped_stack = mod_api::ItemStack::of(vanilla_chest);
        let mut removal_patch = mod_api::Compound::new();
        removal_patch.insert(
            mod_api::JavaString::from("!minecraft:equippable"),
            mod_api::Tag::Compound(mod_api::Compound::new()),
        );
        stripped_stack.apply_components(&removal_patch).unwrap();
        let mut draw_stripped = CountingDraw::default();
        let mut stock_stripped = CountingStock::hiding_all(ArmorLayerSlot::Chest);
        vanilla_layer
            .submit(
                &make_state(Some(stripped_stack)),
                None,
                &mut draw_stripped,
                &mut stock_stripped,
            )
            .unwrap();
        assert_eq!(
            draw_stripped.quads, 0,
            "!minecraft:equippable removal must suppress GeckoLib armour even with item default"
        );
        assert_eq!(stock_stripped.drawn.len(), 3);
    }

    #[test]
    fn geo_armor_layers_route_triggers_independently_evict_gone_wearers_and_survive_factory_panic()
    {
        use crate::{PlayState, RawAnimation};
        use mod_api::{EntityRenderLayer, StockLayer, StockLayerDraw};

        #[derive(Default)]
        struct RecordingDraw {
            max_y: f32,
        }
        impl BlockEntityDrawContext for RecordingDraw {
            fn push(&mut self) {}
            fn pop(&mut self) {}
            fn translate(&mut self, by: [f32; 3]) {
                self.max_y = self.max_y.max(by[1]);
            }
            fn rotate_about(&mut self, _axis: [f32; 3], _degrees: f32, _pivot: [f32; 3]) {}
            fn scale(&mut self, _by: [f32; 3]) {}
            fn quad(&mut self, _: &str, _: [[f32; 3]; 4], _: [f32; 4], _: u32) -> bool {
                true
            }
        }
        struct NoopStock;
        impl StockLayerDraw for NoopStock {
            fn draw_stock_layer(&mut self, _: StockLayer) -> Result<(), String> {
                Ok(())
            }
        }

        // 1. Multiple armour layers on one entity: a trigger for "chest_ctrl" must not be
        //    consumed by the helmet layer rendered before it.
        let head_item = mod_api::__private::parts_installation::item_key(50);
        let chest_item = mod_api::__private::parts_installation::item_key(51);
        let model = parse_geometry_json(
            r#"{
              "format_version": "1.12.0",
              "minecraft:geometry": [{
                "description": { "identifier": "geometry.multi_armor" },
                "bones": [
                  { "name": "armorHead", "pivot": [0, 24, 0], "cubes": [] },
                  { "name": "armorBody", "pivot": [0, 24, 0], "cubes": [] }
                ]
              }]
            }"#,
        )
        .unwrap();
        let anims = parse_animations_json(
            r#"{
              "format_version": "1.8.0",
              "animations": {
                "pulse": { "animation_length": 1.0, "bones": { "armorBody": { "position": [0, 16, 0] } } },
                "glow": {
                  "animation_length": 1.0,
                  "bones": {
                    "armorHead": { "position": [0, 16, 0] },
                    "armorBody": { "position": [0, 16, 0] }
                  }
                }
              }
            }"#,
        )
        .unwrap();
        let rt = Arc::new(crate::GeckoLibRuntime::new());
        rt.cache()
            .insert_model("mymod:armor/multi", Arc::new(model));
        rt.cache()
            .insert_animations("mymod:armor/multi_anims", Arc::new(anims));

        let entity_renderer = GeoEntityRenderer::new_with_runtime(
            Some(Arc::clone(&rt)),
            "mymod:armor/multi",
            "mymod:armor/multi",
        )
        .with_controllers("mymod:armor/multi_anims", || {
            vec![AnimationController::new("body_ctrl", 0, |_| {
                PlayState::Stop
            })]
        });
        let head_layer = GeoArmorLayer::new_with_runtime(
            Some(Arc::clone(&rt)),
            ArmorLayerSlot::Head,
            head_item,
            "mymod:armor/multi",
            "mymod:armor/multi",
        )
        .with_controllers("mymod:armor/multi_anims", || {
            vec![
                AnimationController::new("head_ctrl", 0, |_| PlayState::Stop)
                    .triggerable_anim("glow", RawAnimation::begin().then_play("glow")),
            ]
        });
        let chest_layer = GeoArmorLayer::new_with_runtime(
            Some(Arc::clone(&rt)),
            ArmorLayerSlot::Chest,
            chest_item,
            "mymod:armor/multi",
            "mymod:armor/multi",
        )
        .with_controllers("mymod:armor/multi_anims", || {
            vec![
                AnimationController::new("chest_ctrl", 0, |_| PlayState::Stop)
                    .triggerable_anim("pulse", RawAnimation::begin().then_play("pulse"))
                    .triggerable_anim("glow", RawAnimation::begin().then_play("glow")),
            ]
        });

        let make_piece = |key, slot: &str| {
            let mut s = mod_api::ItemStack::of(key);
            s.set(
                &EquippableComponent,
                EquippableData {
                    slot: slot.to_owned(),
                    asset_id: Some("mymod:multi".to_owned()),
                },
            )
            .unwrap();
            s
        };
        let make_state_at = |age: f32| -> mod_api::EntityRenderState {
            mod_api::__private::built::EntityRenderState {
                id: 777,
                partial: 0.0,
                age,
                yaw: 0.0,
                pitch: 0.0,
                position: [0.0; 3],
                size: [0.6, 1.8],
                eye_height: 1.62,
                distance_to_camera_sq: 1.0,
                living: None,
                tnt_fuse: None,
                orb_value: None,
                painting: None,
                item_frame: None,
                attachments: None,
                equipment: Some(Box::new([
                    Some(make_piece(head_item, "head")),
                    Some(make_piece(chest_item, "chest")),
                    None,
                    None,
                ])),
            }
            .into()
        };
        let state = make_state_at(10.0);

        // 1a. Named trigger for "chest_ctrl" passes through GeoEntityRenderer and head_layer
        //     untouched and drives chest_layer.
        rt.triggers().push_entity(
            777,
            crate::network::PendingAnimCommand::Trigger {
                controller_name: Some("chest_ctrl".into()),
                anim_name: "pulse".into(),
            },
        );
        let mut entity_draw = RecordingDraw::default();
        let mut head_draw = RecordingDraw::default();
        let mut chest_draw = RecordingDraw::default();
        mod_api::EntityRenderer::submit(&entity_renderer, &state, &mut entity_draw).unwrap();
        head_layer
            .submit(&state, None, &mut head_draw, &mut NoopStock)
            .unwrap();
        chest_layer
            .submit(&state, None, &mut chest_draw, &mut NoopStock)
            .unwrap();
        assert!(
            chest_draw.max_y >= 0.99,
            "trigger addressed to chest_ctrl must drive armorBody translation (+16/16 = 1.0) after entity_renderer + head_layer run, got {}",
            chest_draw.max_y
        );

        // 1b. Unnamed broadcast (`controller_name: None`) reaches EVERY layer that owns a matching
        //     triggerable animation on the same tick, and unowned named commands are dropped on
        //     the next tick instead of queuing forever.
        let state_b = make_state_at(12.0);
        rt.triggers().push_entity(
            777,
            crate::network::PendingAnimCommand::Trigger {
                controller_name: None,
                anim_name: "glow".into(),
            },
        );
        rt.triggers().push_entity(
            777,
            crate::network::PendingAnimCommand::Trigger {
                controller_name: Some("nonexistent_ctrl".into()),
                anim_name: "pulse".into(),
            },
        );
        let mut head_b = RecordingDraw::default();
        let mut chest_b = RecordingDraw::default();
        head_layer
            .submit(&state_b, None, &mut head_b, &mut NoopStock)
            .unwrap();
        chest_layer
            .submit(&state_b, None, &mut chest_b, &mut NoopStock)
            .unwrap();
        assert!(
            head_b.max_y >= 0.99 && chest_b.max_y >= 0.99,
            "unnamed broadcast must reach both head_layer ({}) and chest_layer ({})",
            head_b.max_y,
            chest_b.max_y
        );
        let state_next = make_state_at(13.0);
        head_layer
            .submit(
                &state_next,
                None,
                &mut RecordingDraw::default(),
                &mut NoopStock,
            )
            .unwrap();
        assert_eq!(
            rt.triggers().pending_entity_count(777),
            0,
            "expired broadcast and unowned named commands must be dropped on the next tick"
        );

        // 2. Client level unload clears registered caches on a scoped runtime (without touching
        //    the process-global runtime used by parallel tests).
        let scoped_rt = crate::GeckoLibRuntime::new();
        let scoped_cache = Arc::new(AnimatableInstanceCache::new());
        scoped_rt.register_instance_cache(&scoped_cache);
        scoped_cache.manager_for(777, |_| {});
        assert_eq!(scoped_cache.len(), 1);
        scoped_rt.clear_instance_caches();
        assert!(
            scoped_cache.is_empty(),
            "client_level_unload must clear registered instance caches"
        );

        // 3. A panicking controller factory must not poison AnimatableInstanceCache.
        let cache = AnimatableInstanceCache::new();
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            cache.manager_for(1, |_| panic!("broken mod factory"));
        }));
        assert!(panicked.is_err());
        let recovered = cache.manager_for(2, |mgr| {
            mgr.add_controller(AnimationController::new("ok", 0, |_| PlayState::Stop));
        });
        assert!(recovered.lock().unwrap().has_controller("ok"));
    }

    #[test]
    fn shipped_renderers_expose_animatable_to_controllers_and_keyframe_handlers() {
        use crate::RawAnimation;
        use mod_api::{EntityRenderLayer, StockLayer, StockLayerDraw};
        use std::sync::Mutex;

        struct TestAnim {
            tag: &'static str,
        }
        struct NoopDraw;
        impl BlockEntityDrawContext for NoopDraw {
            fn push(&mut self) {}
            fn pop(&mut self) {}
            fn translate(&mut self, _: [f32; 3]) {}
            fn rotate_about(&mut self, _: [f32; 3], _: f32, _: [f32; 3]) {}
            fn scale(&mut self, _: [f32; 3]) {}
            fn quad(&mut self, _: &str, _: [[f32; 3]; 4], _: [f32; 4], _: u32) -> bool {
                true
            }
        }
        struct NoopStock;
        impl StockLayerDraw for NoopStock {
            fn draw_stock_layer(&mut self, _: StockLayer) -> Result<(), String> {
                Ok(())
            }
        }

        let model = Arc::new(
            parse_geometry_json(
                r#"{
                  "format_version": "1.12.0",
                  "minecraft:geometry": [{
                    "description": { "identifier": "geometry.anim_probe" },
                    "bones": [
                      { "name": "root", "pivot": [0, 0, 0], "cubes": [] },
                      { "name": "armorBody", "pivot": [0, 24, 0], "cubes": [] }
                    ]
                  }]
                }"#,
            )
            .unwrap(),
        );
        let anims = parse_animations_json(
            r#"{
              "format_version": "1.8.0",
              "animations": {
                "ping": {
                  "animation_length": 1.0,
                  "bones": { "root": { "position": [0, 1, 0] } },
                  "timeline": { "0.25": "ding" }
                }
              }
            }"#,
        )
        .unwrap();
        let rt = Arc::new(crate::GeckoLibRuntime::new());
        rt.cache()
            .insert_model("mymod:anim_probe", Arc::clone(&model));
        rt.cache()
            .insert_animations("mymod:anim_probe_anims", Arc::new(anims));

        let seen_state: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_kf: Arc<Mutex<Vec<(&'static str, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let make_factory = || {
            let s = Arc::clone(&seen_state);
            let k = Arc::clone(&seen_kf);
            move || {
                let s2 = Arc::clone(&s);
                let k2 = Arc::clone(&k);
                vec![
                    AnimationController::new("probe", 0, move |test| {
                        if let Some(a) = test.animatable::<TestAnim>() {
                            s2.lock().unwrap().push(a.tag);
                        }
                        test.set_and_continue(RawAnimation::begin().then_play("ping"))
                    })
                    .with_custom_instruction_keyframe_handler(
                        move |data, state| {
                            if let Some(a) = state.animatable::<TestAnim>() {
                                k2.lock().unwrap().push((a.tag, data.instructions.clone()));
                            }
                        },
                    ),
                ]
            }
        };

        // 1. GeoEntityRenderer (advance from tick 0 -> 10 to cross the 0.25s keyframe).
        let entity_renderer = GeoEntityRenderer::new_with_runtime(
            Some(Arc::clone(&rt)),
            "mymod:anim_probe",
            "mymod:anim_probe",
        )
        .with_controllers("mymod:anim_probe_anims", make_factory())
        .with_animatable(Arc::new(TestAnim { tag: "entity" }));
        let chest_item = mod_api::__private::parts_installation::item_key(88);
        let mut chest_stack = mod_api::ItemStack::of(chest_item);
        chest_stack
            .set(
                &EquippableComponent,
                EquippableData {
                    slot: "chest".to_owned(),
                    asset_id: Some("mymod:probe".to_owned()),
                },
            )
            .unwrap();
        let make_entity = |age: f32| -> mod_api::EntityRenderState {
            mod_api::__private::built::EntityRenderState {
                id: 901,
                partial: 0.0,
                age,
                yaw: 0.0,
                pitch: 0.0,
                position: [0.0; 3],
                size: [0.6, 1.8],
                eye_height: 1.62,
                distance_to_camera_sq: 1.0,
                living: None,
                tnt_fuse: None,
                orb_value: None,
                painting: None,
                item_frame: None,
                attachments: None,
                equipment: Some(Box::new([None, Some(chest_stack.clone()), None, None])),
            }
            .into()
        };
        mod_api::EntityRenderer::submit(&entity_renderer, &make_entity(0.0), &mut NoopDraw)
            .unwrap();
        mod_api::EntityRenderer::submit(&entity_renderer, &make_entity(10.0), &mut NoopDraw)
            .unwrap();

        // 2. GeoBlockRenderer.
        let block_renderer = GeoBlockRenderer::new_with_runtime(
            Some(Arc::clone(&rt)),
            "mymod:anim_probe",
            "mymod:anim_probe",
        )
        .with_controllers("mymod:anim_probe_anims", make_factory())
        .with_animatable(Arc::new(TestAnim { tag: "block" }));
        block_renderer.submit_at([1, 2, 3], 0.0, 0.0, &mut NoopDraw);
        block_renderer.submit_at([1, 2, 3], 10.0, 0.0, &mut NoopDraw);

        // 3. GeoItemRenderer.
        let item_renderer = GeoItemRenderer {
            model: Arc::clone(&model),
            baked: BakedSpecialGeoModel {
                bone_geometries: HashMap::new(),
            },
            animation_set_id: Some("mymod:anim_probe_anims".into()),
            default_animation: None,
            syncable_id: None,
            controller_factory: Some(Arc::new(make_factory())),
            animatable: None,
            instances: Arc::new(AnimatableInstanceCache::new()),
            runtime: Some(Arc::clone(&rt)),
        }
        .with_animatable(Arc::new(TestAnim { tag: "item" }));
        item_renderer.pose_for_stack(&(Some(303), None), 0.0, 0.0);
        item_renderer.pose_for_stack(&(Some(303), None), 10.0, 0.0);

        // 4. GeoArmorLayer.
        let armor_layer = GeoArmorLayer::new_with_runtime(
            Some(Arc::clone(&rt)),
            ArmorLayerSlot::Chest,
            chest_item,
            "mymod:anim_probe",
            "mymod:anim_probe",
        )
        .with_controllers("mymod:anim_probe_anims", make_factory())
        .with_animatable(Arc::new(TestAnim { tag: "armor" }));
        armor_layer
            .submit(&make_entity(0.0), None, &mut NoopDraw, &mut NoopStock)
            .unwrap();
        armor_layer
            .submit(&make_entity(10.0), None, &mut NoopDraw, &mut NoopStock)
            .unwrap();

        let state_tags = seen_state.lock().unwrap().clone();
        let kf_tags = seen_kf.lock().unwrap().clone();
        for expected in ["entity", "block", "item", "armor"] {
            assert!(
                state_tags.contains(&expected),
                "controller state handler must see animatable for {expected}, saw {state_tags:?}"
            );
            assert!(
                kf_tags.contains(&(expected, "ding".to_owned())),
                "keyframe handler must see animatable for {expected}, saw {kf_tags:?}"
            );
        }
    }
}
