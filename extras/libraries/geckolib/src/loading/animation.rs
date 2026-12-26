//! Bedrock Actor Animation JSON (`1.8.0`) loader and baker to [`BakedAnimations`], faithfully
//! matching GeckoLib 26.3's `ActorAnimation`, `ActorBoneAnimation`, `ActorBoneAnimationEntry`,
//! and `ActorBoneAnimationKeyframe`.

use crate::animation::easing::EasingType;
use crate::animation::loop_type::LoopType;
use crate::cache::animation::{
    Animation, BakedAnimations, BoneAnimation, CustomInstructionKeyframeData, Keyframe,
    KeyframeMarkers, KeyframeStack, ParticleKeyframeData, SoundKeyframeData,
};
use crate::math::{MathParser, MathValue};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

/// Epsilon used by GeckoLib for `pre` / `post` keyframe timestamp offsets (`Mth.EPSILON`).
const KEYFRAME_EPSILON: f64 = 1.0e-5;

/// Error returned when parsing a Bedrock `.animation.json` file fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnimationLoadError(pub String);

impl std::fmt::Display for AnimationLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AnimationLoadError {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TrackKind {
    Position,
    Rotation,
    Scale,
}

/// Parse and bake a Bedrock `.animation.json` document into [`BakedAnimations`].
pub fn parse_animations_json(json: &str) -> Result<BakedAnimations, AnimationLoadError> {
    let root: Value =
        serde_json::from_str(json).map_err(|e| AnimationLoadError(format!("invalid JSON: {e}")))?;
    let anims_obj = root
        .get("animations")
        .and_then(Value::as_object)
        .ok_or_else(|| AnimationLoadError("missing 'animations' object".into()))?;

    let mut parser = MathParser::new();
    let mut animations = HashMap::with_capacity(anims_obj.len());

    for (name, anim_val) in anims_obj {
        match bake_animation(name, anim_val, &mut parser) {
            Ok(baked) => {
                animations.insert(name.clone(), Arc::new(baked));
            }
            Err(err) => {
                log::warn!("GeckoLib: skipping malformed animation '{name}': {err}");
            }
        }
    }

    Ok(BakedAnimations { animations })
}

fn bake_animation(
    name: &str,
    val: &Value,
    parser: &mut MathParser,
) -> Result<Animation, AnimationLoadError> {
    let obj = val
        .as_object()
        .ok_or_else(|| AnimationLoadError(format!("animation '{name}' is not an object")))?;

    let loop_type = match obj.get("loop") {
        Some(Value::Bool(true)) => LoopType::Loop,
        Some(Value::Bool(false)) | None => LoopType::PlayOnce,
        Some(Value::String(s)) => {
            let parsed = LoopType::from_name(s);
            if parsed == LoopType::Default {
                LoopType::PlayOnce
            } else {
                parsed
            }
        }
        _ => LoopType::PlayOnce,
    };

    let mut bone_animations = Vec::new();
    let mut max_keyframe_time = 0.0_f64;

    if let Some(bones_obj) = obj.get("bones").and_then(Value::as_object) {
        for (bone_name, bone_val) in bones_obj {
            let bone_obj = bone_val.as_object().ok_or_else(|| {
                AnimationLoadError(format!(
                    "bone '{bone_name}' in animation '{name}' is not an object"
                ))
            })?;
            let (position, pos_len) = match bone_obj.get("position") {
                Some(v) => bake_track(v, TrackKind::Position, parser)?,
                None => (KeyframeStack::default(), 0.0),
            };
            let (rotation, rot_len) = match bone_obj.get("rotation") {
                Some(v) => bake_track(v, TrackKind::Rotation, parser)?,
                None => (KeyframeStack::default(), 0.0),
            };
            let (scale, scale_len) = match bone_obj.get("scale") {
                Some(v) => bake_track(v, TrackKind::Scale, parser)?,
                None => (KeyframeStack::default(), 0.0),
            };
            max_keyframe_time = max_keyframe_time.max(pos_len).max(rot_len).max(scale_len);
            bone_animations.push(BoneAnimation {
                bone_name: bone_name.clone(),
                rotation,
                position,
                scale,
            });
        }
    }

    let length = match obj.get("animation_length").and_then(Value::as_f64) {
        Some(len) => len,
        None => {
            if max_keyframe_time == 0.0 {
                f64::MAX
            } else {
                max_keyframe_time
            }
        }
    };

    let keyframe_markers = bake_markers(obj)?;

    Ok(Animation::new(
        name.to_owned(),
        length,
        loop_type,
        bone_animations,
        keyframe_markers,
    ))
}

fn bake_markers(
    obj: &serde_json::Map<String, Value>,
) -> Result<KeyframeMarkers, AnimationLoadError> {
    let mut sounds = Vec::new();
    if let Some(map) = obj.get("sound_effects").and_then(Value::as_object) {
        for (ts_str, val) in map {
            let time = parse_timestamp(ts_str)?;
            let sound = val
                .get("effect")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            sounds.push(SoundKeyframeData { time, sound });
        }
        sounds.sort_by(|a, b| a.time.total_cmp(&b.time));
    }

    let mut particles = Vec::new();
    if let Some(map) = obj.get("particle_effects").and_then(Value::as_object) {
        for (ts_str, val) in map {
            let time = parse_timestamp(ts_str)?;
            let effect = val
                .get("effect")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let locator = val
                .get("locator")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let script = val
                .get("pre_effect_script")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            particles.push(ParticleKeyframeData {
                time,
                effect,
                locator,
                script,
            });
        }
        particles.sort_by(|a, b| a.time.total_cmp(&b.time));
    }

    let mut custom_instructions = Vec::new();
    if let Some(map) = obj.get("timeline").and_then(Value::as_object) {
        for (ts_str, val) in map {
            let time = parse_timestamp(ts_str)?;
            let instructions = val.as_str().unwrap_or_default().to_owned();
            custom_instructions.push(CustomInstructionKeyframeData { time, instructions });
        }
        custom_instructions.sort_by(|a, b| a.time.total_cmp(&b.time));
    }

    Ok(KeyframeMarkers {
        sounds,
        particles,
        custom_instructions,
    })
}

struct Triplet {
    x: Keyframe,
    y: Keyframe,
    z: Keyframe,
}

fn bake_track(
    val: &Value,
    kind: TrackKind,
    parser: &mut MathParser,
) -> Result<(KeyframeStack, f64), AnimationLoadError> {
    let mut triplets: Vec<Triplet> = Vec::new();
    let mut max_time = 0.0_f64;

    let single_ctx = KeyframeBakeCtx {
        kind,
        force_linear: true,
        easing_str: None,
        easing_args: None,
    };
    if val.is_number() || val.is_string() || val.is_array() {
        bake_keyframe_node(val, 0.0, single_ctx, &mut triplets, parser)?;
    } else if let Some(obj) = val.as_object() {
        if obj.contains_key("vector") || obj.contains_key("pre") || obj.contains_key("post") {
            bake_keyframe_node(val, 0.0, single_ctx, &mut triplets, parser)?;
        } else {
            let mut entries: Vec<(f64, &Value)> = Vec::with_capacity(obj.len());
            for (k, v) in obj {
                let ts = parse_timestamp(k)?;
                if ts > max_time {
                    max_time = ts;
                }
                entries.push((ts, v));
            }
            entries.sort_by(|a, b| a.0.total_cmp(&b.0));
            let force_linear = entries.len() == 1;
            let ctx = KeyframeBakeCtx {
                kind,
                force_linear,
                easing_str: None,
                easing_args: None,
            };
            for (ts, kf_val) in entries {
                bake_keyframe_node(kf_val, ts, ctx, &mut triplets, parser)?;
            }
        }
    }

    if triplets.is_empty() {
        return Ok((KeyframeStack::default(), max_time));
    }

    let mut x = Vec::with_capacity(triplets.len());
    let mut y = Vec::with_capacity(triplets.len());
    let mut z = Vec::with_capacity(triplets.len());
    for t in triplets {
        x.push(t.x);
        y.push(t.y);
        z.push(t.z);
    }

    apply_catmull_rom_args(&mut x);
    apply_catmull_rom_args(&mut y);
    apply_catmull_rom_args(&mut z);

    Ok((KeyframeStack { x, y, z }, max_time))
}

#[derive(Clone, Copy)]
struct KeyframeBakeCtx<'a> {
    kind: TrackKind,
    force_linear: bool,
    easing_str: Option<&'a str>,
    easing_args: Option<&'a [Value]>,
}

fn bake_keyframe_node(
    val: &Value,
    timestamp: f64,
    ctx: KeyframeBakeCtx<'_>,
    out: &mut Vec<Triplet>,
    parser: &mut MathParser,
) -> Result<(), AnimationLoadError> {
    if let Some(obj) = val.as_object() {
        let next_ctx = KeyframeBakeCtx {
            kind: ctx.kind,
            force_linear: ctx.force_linear,
            easing_str: obj
                .get("lerp_mode")
                .or_else(|| obj.get("easing"))
                .and_then(Value::as_str)
                .or(ctx.easing_str),
            easing_args: obj
                .get("easingArgs")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .or(ctx.easing_args),
        };

        if let Some(pre) = obj.get("pre") {
            bake_keyframe_node(pre, timestamp - KEYFRAME_EPSILON, next_ctx, out, parser)?;
        }
        if let Some(vec_val) = obj.get("vector") {
            let triplet = bake_triplet(timestamp, vec_val, next_ctx, out.last(), parser)?;
            out.push(triplet);
        }
        if let Some(post) = obj.get("post") {
            bake_keyframe_node(post, timestamp + KEYFRAME_EPSILON, next_ctx, out, parser)?;
        }
        return Ok(());
    }

    let triplet = bake_triplet(timestamp, val, ctx, out.last(), parser)?;
    out.push(triplet);
    Ok(())
}

fn bake_triplet(
    timestamp: f64,
    vec_val: &Value,
    ctx: KeyframeBakeCtx<'_>,
    prev: Option<&Triplet>,
    parser: &mut MathParser,
) -> Result<Triplet, AnimationLoadError> {
    let (mut vx, mut vy, mut vz) = parse_vector_values(vec_val, parser)?;
    if ctx.kind == TrackKind::Rotation {
        vx = vx.negated().to_radians();
        vy = vy.negated().to_radians();
        vz = vz.to_radians();
    }

    let easing_type = if ctx.force_linear {
        EasingType::Linear
    } else {
        ctx.easing_str
            .map_or(EasingType::Linear, EasingType::from_name)
    };

    let mut compiled_args = Vec::new();
    if let Some(args) = ctx.easing_args {
        for arg in args {
            compiled_args.push(compile_double_or_string(arg, parser)?);
        }
    }

    let prev_time = prev.map_or(0.0, |t| t.x.start_time);
    let length = timestamp - prev_time;

    let make_kf = |end: MathValue, prev_end: Option<&MathValue>| Keyframe {
        start_time: timestamp,
        length,
        start_value: prev_end.cloned().unwrap_or_else(|| end.clone()),
        end_value: end,
        easing_type,
        easing_args: compiled_args.clone(),
    };

    Ok(Triplet {
        x: make_kf(vx, prev.map(|t| &t.x.end_value)),
        y: make_kf(vy, prev.map(|t| &t.y.end_value)),
        z: make_kf(vz, prev.map(|t| &t.z.end_value)),
    })
}

fn parse_vector_values(
    val: &Value,
    parser: &mut MathParser,
) -> Result<(MathValue, MathValue, MathValue), AnimationLoadError> {
    if let Some(arr) = val.as_array() {
        let x = arr
            .first()
            .map(|v| compile_double_or_string(v, parser))
            .transpose()?
            .unwrap_or(MathValue::Constant(0.0));
        let y = arr
            .get(1)
            .map(|v| compile_double_or_string(v, parser))
            .transpose()?
            .unwrap_or_else(|| x.clone());
        let z = arr
            .get(2)
            .map(|v| compile_double_or_string(v, parser))
            .transpose()?
            .unwrap_or_else(|| x.clone());
        return Ok((x, y, z));
    }
    let v = compile_double_or_string(val, parser)?;
    Ok((v.clone(), v.clone(), v))
}

fn compile_double_or_string(
    val: &Value,
    parser: &mut MathParser,
) -> Result<MathValue, AnimationLoadError> {
    if let Some(n) = val.as_f64() {
        Ok(MathValue::Constant(n))
    } else if let Some(s) = val.as_str() {
        parser
            .compile(s)
            .map_err(|e| AnimationLoadError(format!("Molang error in '{s}': {e}")))
    } else {
        Err(AnimationLoadError(format!(
            "expected number or Molang string, got {val}"
        )))
    }
}

fn parse_timestamp(s: &str) -> Result<f64, AnimationLoadError> {
    s.parse::<f64>()
        .map_err(|_| AnimationLoadError(format!("invalid timestamp '{s}'")))
}

/// Populate Catmull-Rom `[p0, p3]` control points matching GeckoLib `CatmullRomEasing#modifyKeyframes`.
fn apply_catmull_rom_args(keyframes: &mut [Keyframe]) {
    let len = keyframes.len();
    for i in 0..len {
        if keyframes[i].easing_type == EasingType::CatmullRom {
            let p0 = if i < 2 {
                keyframes[i].start_value.clone()
            } else {
                keyframes[i - 2].end_value.clone()
            };
            let p3 = if i + 1 >= len {
                keyframes[i].end_value.clone()
            } else {
                keyframes[i + 1].end_value.clone()
            };
            keyframes[i].easing_args = vec![p0, p3];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::MolangContext;

    #[test]
    fn parses_keyframes_easings_and_markers() {
        let json = r#"{
            "format_version": "1.8.0",
            "animations": {
                "animation.example.wave": {
                    "loop": true,
                    "animation_length": 2.0,
                    "bones": {
                        "arm": {
                            "rotation": {
                                "0.0": [0, 0, 0],
                                "1.0": {"vector": [0, 0, 90], "easing": "easeInOutSine"},
                                "2.0": {"vector": [0, 0, "math.sin(q.anim_time * 180) * 45"], "easing": "catmullrom"}
                            }
                        }
                    },
                    "sound_effects": {
                        "0.5": {"effect": "minecraft:entity.experience_orb.pickup"}
                    },
                    "timeline": {
                        "1.0": "wave_peak"
                    }
                }
            }
        }"#;
        let baked = parse_animations_json(json).unwrap();
        let anim = baked.get("animation.example.wave").unwrap();
        assert_eq!(anim.loop_type, LoopType::Loop);
        assert_eq!(anim.length, 2.0);
        assert_eq!(anim.bone_animations.len(), 1);
        assert_eq!(anim.bone_animations[0].rotation.z.len(), 3);
        assert_eq!(
            anim.bone_animations[0].rotation.z[1].easing_type,
            EasingType::EaseInOutSine
        );
        let mut ctx = MolangContext::empty();
        let val = anim.bone_animations[0].rotation.z[1]
            .end_value
            .eval(&mut ctx);
        assert!((val - 90.0_f64.to_radians()).abs() < 1e-6);
        assert!(anim.used_variables.contains("query.anim_time"));
        assert_eq!(anim.keyframe_markers.sounds.len(), 1);
        assert_eq!(anim.keyframe_markers.custom_instructions.len(), 1);
    }
}
