//! Bone snapshot evaluation matching GeckoLib 26.3's `AnimationProcessor`.

use super::easing::EasingType;
use super::state::{AnimationPoint, Axis, BoneSnapshot, BoneSnapshots, ControllerState, Transform};
use crate::math::MolangContext;
use crate::math::functions::wrap_degrees;
use std::collections::HashSet;

/// Evaluates [`ControllerState`]s into posed [`BoneSnapshots`].
pub struct AnimationProcessor;

impl AnimationProcessor {
    /// Apply `controller_state`'s keyframes (and transitions/resets) onto `snapshots`.
    pub fn apply_controller_state(
        controller_state: &ControllerState,
        snapshots: &mut BoneSnapshots,
    ) {
        Self::apply_controller_state_with_life_time(controller_state, snapshots, None);
    }

    /// Apply `controller_state` onto `snapshots` with an optional default `query.life_time`
    /// (in seconds) so callers need not allocate a `query_values` map per entity per frame.
    pub fn apply_controller_state_with_life_time(
        controller_state: &ControllerState,
        snapshots: &mut BoneSnapshots,
        life_time_seconds: Option<f64>,
    ) {
        let animation = &controller_state.animation_point;
        let prev_animation = controller_state.prev_animation_point.as_ref();
        let easing_override = controller_state.easing_override;
        let additive = controller_state.additive;
        let is_transitioning = controller_state.transition_time >= 0.0;
        let mut transitioned_bones: Option<HashSet<String>> = if is_transitioning {
            Some(HashSet::with_capacity(
                animation.animation.bone_animations.len(),
            ))
        } else {
            None
        };

        let mut ctx = MolangContext::with_queries(&controller_state.query_values)
            .with_time_defaults(
                animation.anim_time,
                life_time_seconds.unwrap_or(animation.anim_time),
            );

        for (bone_idx, bone_anim) in animation.animation.bone_animations.iter().enumerate() {
            let Some(snapshot) = snapshots.get_mut(&bone_anim.bone_name) else {
                continue;
            };
            if let Some(set) = transitioned_bones.as_mut() {
                set.insert(bone_anim.bone_name.clone());
            }
            apply_bone_transforms(
                snapshot,
                BoneEvalCtx {
                    bone_idx,
                    state: controller_state,
                    animation,
                    prev_animation,
                    easing_override,
                },
                additive,
                &mut ctx,
            );
        }

        if let (Some(prev), Some(seen)) = (prev_animation, transitioned_bones.as_ref()) {
            let reset_state = ControllerState {
                animation_point: prev.clone(),
                prev_animation_point: None,
                transition_time: controller_state.transition_time,
                transition_ticks: controller_state.transition_ticks,
                additive,
                easing_override,
                query_values: controller_state.query_values.clone(),
            };
            for (bone_idx, bone_anim) in prev.animation.bone_animations.iter().enumerate() {
                if seen.contains(&bone_anim.bone_name) {
                    continue;
                }
                let Some(snapshot) = snapshots.get_mut(&bone_anim.bone_name) else {
                    continue;
                };
                apply_bone_transforms(
                    snapshot,
                    BoneEvalCtx {
                        bone_idx,
                        state: &reset_state,
                        animation: prev,
                        prev_animation: None,
                        easing_override,
                    },
                    additive,
                    &mut ctx,
                );
            }
        }
    }
}

#[derive(Clone, Copy)]
struct BoneEvalCtx<'a> {
    bone_idx: usize,
    state: &'a ControllerState,
    animation: &'a AnimationPoint,
    prev_animation: Option<&'a AnimationPoint>,
    easing_override: Option<EasingType>,
}

fn apply_bone_transforms(
    snapshot: &mut BoneSnapshot,
    eval: BoneEvalCtx<'_>,
    additive: bool,
    ctx: &mut MolangContext<'_>,
) {
    let sx = eval_axis(&snapshot.bone_name, eval, Transform::Scale, Axis::X, ctx);
    let sy = eval_axis(&snapshot.bone_name, eval, Transform::Scale, Axis::Y, ctx);
    let sz = eval_axis(&snapshot.bone_name, eval, Transform::Scale, Axis::Z, ctx);
    if additive {
        snapshot.scale.x *= sx;
        snapshot.scale.y *= sy;
        snapshot.scale.z *= sz;
    } else {
        snapshot.scale = glam::Vec3::new(sx, sy, sz);
    }

    let rx = eval_axis(&snapshot.bone_name, eval, Transform::Rotation, Axis::X, ctx);
    let ry = eval_axis(&snapshot.bone_name, eval, Transform::Rotation, Axis::Y, ctx);
    let rz = eval_axis(&snapshot.bone_name, eval, Transform::Rotation, Axis::Z, ctx);
    if additive {
        snapshot.rotation.x += rx;
        snapshot.rotation.y += ry;
        snapshot.rotation.z += rz;
    } else {
        snapshot.rotation = glam::Vec3::new(rx, ry, rz);
    }

    let tx = eval_axis(
        &snapshot.bone_name,
        eval,
        Transform::Translation,
        Axis::X,
        ctx,
    );
    let ty = eval_axis(
        &snapshot.bone_name,
        eval,
        Transform::Translation,
        Axis::Y,
        ctx,
    );
    let tz = eval_axis(
        &snapshot.bone_name,
        eval,
        Transform::Translation,
        Axis::Z,
        ctx,
    );
    if additive {
        snapshot.translation.x += tx;
        snapshot.translation.y += ty;
        snapshot.translation.z += tz;
    } else {
        snapshot.translation = glam::Vec3::new(tx, ty, tz);
    }
}

fn eval_axis(
    bone_name: &str,
    eval: BoneEvalCtx<'_>,
    transform: Transform,
    axis: Axis,
    ctx: &mut MolangContext<'_>,
) -> f32 {
    if eval.state.transition_time >= 0.0 {
        return match eval.prev_animation {
            Some(prev) => eval_transition_value(bone_name, eval, prev, transform, axis, ctx),
            None => eval_reset_value(bone_name, eval, transform, axis, ctx),
        };
    }

    let Some((from_kf, to_kf)) =
        eval.animation
            .current_and_next_keyframe(eval.bone_idx, transform, axis)
    else {
        return transform.default_value();
    };

    let from = from_kf.end_value.eval(ctx);
    if std::ptr::eq(from_kf, to_kf) {
        return from as f32;
    }

    let to = to_kf.end_value.eval(ctx);
    let delta = if to_kf.length == 0.0 {
        0.0
    } else {
        (eval.animation.anim_time - from_kf.start_time) / to_kf.length
    };
    let easing = eval.easing_override.unwrap_or(to_kf.easing_type);
    easing.apply(delta, from, to, &to_kf.easing_args, ctx) as f32
}

fn eval_transition_value(
    bone_name: &str,
    eval: BoneEvalCtx<'_>,
    prev_animation: &AnimationPoint,
    transform: Transform,
    axis: Axis,
    ctx: &mut MolangContext<'_>,
) -> f32 {
    let Some(to_kf) = eval
        .animation
        .current_keyframe(eval.bone_idx, transform, axis)
    else {
        return transform.default_value();
    };

    let from = match prev_animation.find_bone_index(bone_name) {
        None => f64::from(transform.default_value()),
        Some(prev_idx) => {
            let prev_state = ControllerState {
                animation_point: prev_animation.clone(),
                prev_animation_point: None,
                transition_time: -1.0,
                transition_ticks: eval.state.transition_ticks,
                additive: eval.state.additive,
                easing_override: prev_animation.easing_override,
                query_values: eval.state.query_values.clone(),
            };
            let raw = eval_axis(
                bone_name,
                BoneEvalCtx {
                    bone_idx: prev_idx,
                    state: &prev_state,
                    animation: prev_animation,
                    prev_animation: None,
                    easing_override: prev_animation.easing_override,
                },
                transform,
                axis,
                ctx,
            );
            wrap_if_rotation(f64::from(raw), transform)
        }
    };

    let to = to_kf.start_value.eval(ctx);
    let delta = if eval.state.transition_ticks == 0 {
        1.0
    } else {
        (eval.state.transition_time / (f64::from(eval.state.transition_ticks) / 20.0)).min(1.0)
    };
    let easing = eval.easing_override.unwrap_or(to_kf.easing_type);
    easing.apply(delta, from, to, &to_kf.easing_args, ctx) as f32
}

fn eval_reset_value(
    bone_name: &str,
    eval: BoneEvalCtx<'_>,
    transform: Transform,
    axis: Axis,
    ctx: &mut MolangContext<'_>,
) -> f32 {
    let prev_state = ControllerState {
        animation_point: eval.animation.clone(),
        prev_animation_point: None,
        transition_time: -1.0,
        transition_ticks: 0,
        additive: eval.state.additive,
        easing_override: eval.state.easing_override,
        query_values: eval.state.query_values.clone(),
    };
    let delta = if eval.state.transition_ticks == 0 {
        1.0
    } else {
        (eval.state.transition_time / (f64::from(eval.state.transition_ticks) / 20.0)).min(1.0)
    };
    let raw = eval_axis(
        bone_name,
        BoneEvalCtx {
            bone_idx: eval.bone_idx,
            state: &prev_state,
            animation: eval.animation,
            prev_animation: None,
            easing_override: eval.easing_override,
        },
        transform,
        axis,
        ctx,
    );
    let from = wrap_if_rotation(f64::from(raw), transform);
    let to = f64::from(transform.default_value());
    let easing = eval.easing_override.unwrap_or(EasingType::Linear);
    easing.apply(delta, from, to, &[], ctx) as f32
}

fn wrap_if_rotation(value: f64, transform: Transform) -> f64 {
    if transform != Transform::Rotation {
        return value;
    }
    wrap_degrees(value.to_degrees()).to_radians()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation::controller::AnimationController;
    use crate::animation::raw_animation::RawAnimation;
    use crate::loading::{parse_animations_json, parse_geometry_json};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    #[test]
    fn controller_advances_poses_bones_and_fires_sound_keyframe() {
        let geo = parse_geometry_json(
            r#"{
                "format_version": "1.12.0",
                "minecraft:geometry": [{
                    "description": {"identifier": "geometry.box", "texture_width": 16, "texture_height": 16},
                    "bones": [{"name": "arm", "pivot": [0, 0, 0], "cubes": []}]
                }]
            }"#,
        )
        .unwrap();
        let anims = parse_animations_json(
            r#"{
                "format_version": "1.8.0",
                "animations": {
                    "swing": {
                        "loop": true,
                        "animation_length": 1.0,
                        "bones": {
                            "arm": {
                                "rotation": {
                                    "0.0": [0, 0, 0],
                                    "1.0": [0, 0, 90]
                                }
                            }
                        },
                        "sound_effects": {
                            "0.5": {"effect": "example:whoosh"}
                        }
                    }
                }
            }"#,
        )
        .unwrap();

        let heard = Arc::new(Mutex::new(Vec::new()));
        let heard_clone = Arc::clone(&heard);
        let mut controller = AnimationController::new("main", 0, |test| {
            let dead = test
                .get_data(crate::DataTickets::IS_DEAD_OR_DYING)
                .copied()
                .unwrap_or(false);
            assert!(!dead);
            test.set_and_continue(RawAnimation::begin().then_loop("swing"))
        })
        .with_sound_keyframe_handler(move |s, _rs| {
            heard_clone.lock().unwrap().push(s.sound.clone());
        });

        let mut render_state = crate::GeoRenderState::new(0.0, 0.0, 0);
        render_state.add_data(crate::DataTickets::IS_DEAD_OR_DYING, false);

        let state0 = controller
            .extract_state(0.0, 0.0, 0.0, false, &render_state, HashMap::new(), |n| {
                anims.get(n).cloned()
            })
            .unwrap();
        let mut snaps = BoneSnapshots::from_model(&geo);
        AnimationProcessor::apply_controller_state(&state0, &mut snaps);
        assert!((snaps.get("arm").unwrap().rotation.z - 0.0).abs() < 1e-6);

        // Advance 10 ticks = 0.5 seconds (halfway to 90 deg, crossing 0.5s sound marker).
        let state10 = controller
            .extract_state(10.0, 0.0, 0.0, false, &render_state, HashMap::new(), |n| {
                anims.get(n).cloned()
            })
            .unwrap();
        let mut snaps10 = BoneSnapshots::from_model(&geo);
        AnimationProcessor::apply_controller_state(&state10, &mut snaps10);
        assert!(
            (snaps10.get("arm").unwrap().rotation.z - 45.0_f32.to_radians()).abs() < 1e-5,
            "got {}",
            snaps10.get("arm").unwrap().rotation.z.to_degrees()
        );
        assert_eq!(heard.lock().unwrap().as_slice(), &["example:whoosh"]);
    }

    #[test]
    fn negative_animation_length_and_then_wait_never_panic() {
        let anims = parse_animations_json(
            r#"{
              "format_version": "1.8.0",
              "animations": {
                "neg": {
                  "animation_length": -5.0,
                  "bones": {
                    "arm": { "rotation": { "0.0": [0, 0, 0] } }
                  }
                }
              }
            }"#,
        )
        .unwrap();
        let mut controller = AnimationController::new("main", 0, |test| {
            test.set_and_continue(RawAnimation::begin().then_wait(-10).then_play("neg"))
        });
        let rs = crate::GeoRenderState::new(0.0, 0.0, 0);
        let _ = controller.extract_state(0.0, 0.0, 0.0, false, &rs, HashMap::new(), |n| {
            anims.get(n).cloned()
        });
        let _ = controller.extract_state(5.0, 0.0, 0.0, false, &rs, HashMap::new(), |n| {
            anims.get(n).cloned()
        });
    }

    #[test]
    fn loader_defaults_missing_parent_cycle_bad_animation_and_26_3_paths() {
        // Default 16x16 and "geometry.unknown".
        let minimal = parse_geometry_json(
            r#"{ "format_version": "1.12.0", "minecraft:geometry": [{ "description": {}, "bones": [] }] }"#,
        )
        .unwrap();
        assert_eq!(minimal.properties.identifier, "geometry.unknown");
        assert_eq!(minimal.properties.texture_width, 16);
        assert_eq!(minimal.properties.texture_height, 16);

        // Missing parent rejected.
        let missing = parse_geometry_json(
            r#"{ "format_version": "1.12.0", "minecraft:geometry": [{ "bones": [{ "name": "child", "parent": "ghost" }] }] }"#,
        );
        assert!(missing.is_err());

        // Cycle rejected.
        let cycle = parse_geometry_json(
            r#"{ "format_version": "1.12.0", "minecraft:geometry": [{ "bones": [
                { "name": "a", "parent": "b" },
                { "name": "b", "parent": "a" }
            ] }] }"#,
        );
        assert!(cycle.is_err());

        // One bad animation skipped; valid animation in the same file still loads.
        let mixed = parse_animations_json(
            r#"{
              "format_version": "1.8.0",
              "animations": {
                "bad": "not_an_object",
                "good": { "animation_length": 1.0, "bones": {} }
              }
            }"#,
        )
        .unwrap();
        assert!(mixed.get("bad").is_none());
        assert!(mixed.get("good").is_some());

        // GeckoLib 26.3 DefaultedGeoModel paths including with_alt_*.
        let m = crate::DefaultedGeoModel::entity("mymod:dragon")
            .with_alt_model("mymod:alt_dragon")
            .with_alt_animations("mymod:alt_anim")
            .with_alt_texture("mymod:alt_tex");
        assert_eq!(
            crate::GeoModel::model_resource(&m),
            "mymod:entity/alt_dragon"
        );
        assert_eq!(
            crate::GeoModel::animation_resource(&m),
            "mymod:entity/alt_anim"
        );
        assert_eq!(
            crate::GeoModel::texture_resource(&m),
            "mymod:entity/alt_tex"
        );

        // Controllers keep registration order.
        let mut mgr = crate::AnimatableManager::new();
        mgr.add_controller(AnimationController::new("first", 0, |_| {
            crate::PlayState::Stop
        }));
        mgr.add_controller(AnimationController::new("second", 0, |_| {
            crate::PlayState::Stop
        }));
        mgr.add_controller(AnimationController::new("third", 0, |_| {
            crate::PlayState::Stop
        }));
        let names: Vec<&str> = mgr.controllers_mut().map(|c| c.name()).collect();
        assert_eq!(names, vec!["first", "second", "third"]);
    }
}
