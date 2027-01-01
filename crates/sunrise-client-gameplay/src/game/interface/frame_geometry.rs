//! Per-frame CPU geometry: breaking cracks, celestial bodies, first-person hand/arm, and weather.
use super::{weather::precipitation_at, *};
use crate::game::client_side::item_use_client::use_pose;
use sunrise_client::{gfx::CelestialBody, mobs::ModelNormals};
use sunrise_gameplay_common::game::maps::map_id;
use sunrise_gameplay_common::game::native_hooks::camera_math::hand_pose_matrix;

impl crate::game::ClientGame<'_> {
    /// Stored local and remote display positions, keeping the furthest stage on each cell.
    pub fn crack_stages(&self) -> Vec<([i32; 3], u32)> {
        let mut stages: Vec<([i32; 3], u32)> = Vec::new();
        let mut add = |pos: [i32; 3], stage: u32| match stages.iter_mut().find(|c| c.0 == pos) {
            Some(c) => c.1 = c.1.max(stage),
            None => stages.push((pos, stage)),
        };
        if let Some(crack) = &self.client.mining_crack {
            add(crack.pos, u32::from(crack.stage));
            for &pos in &crack.positions {
                add(pos, u32::from(crack.stage));
            }
        }
        for crack in self.client.destroying.values() {
            add(crack.pos, u32::from(crack.stage));
            for &pos in &crack.positions {
                add(pos, u32::from(crack.stage));
            }
        }
        stages
    }

    /// The stage stored at each cracked position, origin and extras alike: what a mod block
    /// entity's draw reads as `crumbling_stage`. Empty, with nothing allocated, when no crack is live.
    pub fn crack_stage_map(&self) -> sunrise_client::fast_hash::FxHashMap<[i32; 3], u8> {
        self.crack_stages()
            .into_iter()
            .filter_map(|(pos, stage)| Some((pos, u8::try_from(stage).ok()?)))
            .collect()
    }

    /// The atlas origin of the `destroy_stage_*` sprite drawn for `stage`, if the atlas has it.
    pub(in crate::game) fn crack_origin(&self, stage: u32) -> Option<[f32; 2]> {
        let name =
            crack_stage_names(self.client.settings.improved_transparency).get(stage as usize)?;
        let r = self.client.gui.atlas.sprites.get(*name)?;
        Some([r.u0, r.v0])
    }

    /// `renderBlockDestroyAnimation`: eligible cells within 32 blocks of the camera,
    /// with each stage sprite's atlas origin. No hook is asked during extraction.
    pub fn cracks(
        &self,
        lp: &crate::game::ClientTurn,
        camera: glam::DVec3,
    ) -> Vec<([i32; 3], [f32; 2])> {
        self.crack_stages()
            .into_iter()
            .filter(|(pos, _)| {
                let d = glam::DVec3::new(f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2]))
                    + 0.5
                    - camera;
                d.length_squared() <= 1024.0
            })
            .filter(|(pos, _)| {
                let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
                let facts = self.common.res.facts();
                let block = facts.get(state);
                !facts.is_air(state)
                    && block.render_shape == sunrise_items::blocks::RenderShape::Model
                    && block.destroy_overlay
            })
            .filter_map(|(pos, stage)| Some((pos, self.crack_origin(stage)?)))
            .collect()
    }
    /// SkyRenderer.renderSunMoonAndStars: bodies on a frame rotated Y -90 then X by angle.
    /// Returns the sun and moon quads with what each is (`celestial_bodies`), and the stars'
    /// frame and brightness (the renderer keeps their geometry, built once). The bodies fade
    /// with the rain (`rainBrightness = 1 - rainLevel`, their colour's alpha).
    #[sunrise_mod_api_macros::replaceable]
    pub(in crate::game::client_side) fn celestial_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        sky: &sunrise_level::environment::Sky,
        rain: f32,
    ) -> (Vec<Vertex>, Vec<CelestialBody>, Option<(glam::Mat4, f32)>) {
        let body_color =
            0x00FF_FFFF | (((1.0 - rain).clamp(0.0, 1.0) * 255.0).round() as u32) << 24;
        let phases = [
            "full_moon",
            "waning_gibbous",
            "third_quarter",
            "waning_crescent",
            "new_moon",
            "waxing_crescent",
            "first_quarter",
            "waxing_gibbous",
        ];
        let phase = phases[(self.common.day_time(&lp.common.lv) / 24000).rem_euclid(8) as usize];
        let moon = format!("environment/celestial/moon/{phase}");
        let (out, bodies) =
            celestial_bodies(&self.client.gui.atlas.sprites, sky, &moon, body_color);
        // SkyRenderer.renderStars: the static star buffer on the same frame.
        let stars = (sky.star_brightness > 0.0)
            .then(|| (celestial_frame(sky.star_angle), sky.star_brightness));
        (out, bodies, stars)
    }
    /// `renderPlayerHand`: ask `RenderArmEvent` before submitting the default arm.
    #[sunrise_mod_api_macros::replaceable]
    pub(in crate::game::client_side) fn first_person_arm(
        &self,
        lp: &crate::game::ClientTurn,
        left: bool,
        m: glam::Mat4,
        light: u32,
        partial: f32,
        out: &mut Vec<Vertex>,
    ) {
        if mod_api::__private::listened(mod_api::HookId::RenderArm) {
            let eye = self.common.eye_position(&lp.common).unwrap_or_default();
            let camera = self.client.native_camera_frame.as_ref().map_or_else(
                || glam::DVec3::from_array(eye),
                |c| glam::DVec3::from(c.position),
            );
            let mut canceled = false;
            self.with_world_view(lp, camera, partial, None, |view| {
                let mut draw = BlockEntityDraw::posed_with_view(
                    view,
                    light,
                    eye.map(|c| c.floor() as i32),
                    m,
                    sunrise_client::block_entity_render::diffuse_lights(
                        lp.common.lv.dim() == Dim::Nether,
                    ),
                    std::mem::take(out),
                )
                .in_first_person()
                .with_quad_budget(
                    self.entity_quad_capacity(),
                    self.entity_batch_reserved_quads(),
                );
                self.native_render_arm(
                    lp,
                    self.own_uuid(lp),
                    self.own_entity_id(lp),
                    left,
                    &mut draw,
                    &mut canceled,
                );
                *out = draw.into_vertices();
            });
            if canceled {
                return;
            }
        }
        self.submit_first_person_arm(left, (m, ModelNormals::new(m)), light, out);
    }

    /// `AvatarRenderer.renderHand`: submit the posed avatar arm without posting another hook.
    pub(in crate::game) fn submit_first_person_arm(
        &self,
        left: bool,
        base: (glam::Mat4, ModelNormals),
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        let Some(avatar) = self.client.player_model.as_ref() else {
            return;
        };
        let Some(arm) = self.client_res().player_arm(avatar.slim, left).as_ref() else {
            return;
        };
        // Selection resolves a texture and model as a pair before submission.
        let sprites = &self.client.gui.atlas.sprites;
        let Some(r) = avatar.skin.as_deref().and_then(|skin| sprites.get(skin)) else {
            return;
        };
        let (sleeve, bit, z_rot) = if left {
            ("left_sleeve", 2, -0.1)
        } else {
            ("right_sleeve", 3, 0.1)
        };
        let hide_sleeve = self
            .client
            .player_model_synced
            .as_ref()
            .is_some_and(|s| s.hidden_model_parts() & (1 << bit) != 0);
        let pose = |p: &sunrise_client::mobs::Part| {
            if hide_sleeve && p.name == sleeve {
                return None;
            }
            let mut pose = p.pose;
            pose[3] = 0.0;
            pose[4] = 0.0;
            pose[5] = if std::ptr::eq(p, arm) { z_rot } else { 0.0 };
            Some(pose)
        };
        sunrise_client::mobs_render::render_model_filtered(
            arm,
            base,
            &pose,
            [r.u0, r.v0, r.u1, r.v1],
            light,
            0,
            out,
        );
    }
    /// FirstPersonHandsAndItemsRenderer: the right arm or the held items of
    /// both hands in view space, converted to camera-relative world space,
    /// and where the arm and each item start, with the `currentRenderedItemId`
    /// a shader pack reads for them.
    pub fn hand_geometry(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        alpha: f64,
    ) -> (Vec<Vertex>, Vec<(u32, i32)>) {
        let (mut out, mut runs) = (Vec::new(), Vec::new());
        self.hand_geometry_into(lp, alpha, &mut out, &mut runs);
        (out, runs)
    }
    /// `getXRot(partial)` (see `text_displays.rs`) for `FirstPersonHandsAndItemsRenderer`, from `player_model_old`, the `xRotO` turns and snaps move.
    pub(in crate::game) fn first_person_pitch(&self, lp: &crate::game::ClientTurn, a: f32) -> f32 {
        let pitch = lp.common.pl.pitch;
        self.client
            .player_model_old
            .map_or(pitch, |old| old.pitch + a * (pitch - old.pitch))
    }
    /// [`Self::hand_geometry`] into reused buffers, which it clears first.
    pub(in crate::game::client_side) fn hand_geometry_into(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        alpha: f64,
        out: &mut Vec<Vertex>,
        runs: &mut Vec<(u32, i32)>,
    ) {
        out.clear();
        runs.clear();
        // F1 hides both; a native HUD mode may keep the hands visible.
        if !self.client.chat_ui.hands_drawn(
            self.common.spectator(&lp.common),
            self.camera_subject(lp).is_some_and(|c| c.is_sleeping),
            self.client.camera_type.is_first_person(),
            lp.common
                .pl
                .player
                .as_ref()
                .is_some_and(|p| !p.health.dead_or_dying()),
            self.client.screen == Screen::Dead,
        ) {
            return;
        }
        let a = alpha as f32;
        let interpolated_pitch = self.first_person_pitch(lp, a);
        // FirstPersonHandsAndItemsRenderer: the swing goes to the hand that
        // swings; each hand has its inverse arm height (the swap scale is 1
        // for every item but spears).
        let swing = lp.common.pl.swing.animation(a);
        let attacks = Hand::BOTH.map(|h| {
            if lp.common.pl.swing.attack_hand() == h {
                swing
            } else {
                0.0
            }
        });
        let heights = self.client.heights.interpolated(a);
        // The hand sway: both hands turn by a tenth of the bobs' lag.
        let to_world = self.client.sway.to_world(a, &self.client.view);
        let eye = self.common.eye_position(&lp.common).unwrap_or_default();
        let light = lp.common.lv.world.light(
            eye[0].floor() as i32,
            eye[1].floor() as i32,
            eye[2].floor() as i32,
        );
        let packed = (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8);
        let shown = self.hands_shown(lp);
        let used_hand = self.common.used_hand(&lp.common);
        let spinning = lp
            .common
            .pl
            .player
            .as_ref()
            .is_some_and(|p| p.auto_spin_attack_ticks > 0);
        let items = self.visible_hand_items();
        let off_hand_empty = items[1].is_none();
        for (i, (hand, item)) in Hand::BOTH.into_iter().zip(items).enumerate() {
            if !shown[i] {
                continue;
            }
            let scale = item.as_ref().map_or(1.0, |stack| {
                self.common
                    .pack
                    .item_models
                    .swap_animation_scale(&sunrise_sim::item_models::stack_view(stack))
            });
            let attack = attacks[i];
            let inverse_height =
                sunrise_client::first_person::equip_displacement(heights[i], scale);
            let snapshot = if mod_api::__private::listened(mod_api::HookId::RenderHand) {
                item.as_ref()
                    .filter(|stack| stack.count > 0)
                    .try_into_api()
                    .ok()
            } else {
                None
            };
            let mut render = mod_api::HandRender {
                player: self.own_uuid(lp),
                player_entity_id: self.own_entity_id(lp),
                hand,
                stack: snapshot.as_ref().and_then(Option::as_ref),
                partial: a,
                interpolated_pitch,
                swing: attack,
                equip: inverse_height,
                // LightCoordsUtil.pack(block, sky), as RenderHandEvent
                // gives it, not the vertex's encoding.
                packed_light: u32::from(light & 15) << 4 | u32::from(light >> 4) << 20,
                translation: [0.0; 3],
                rotation: [0.0; 3],
                scale: 1.0,
            };
            // RenderHandEvent: the mods pose the hand, draw in it or leave vanilla's out.
            if snapshot.is_some()
                && self.render_hand_cancelled(lp, &mut render, to_world, packed, out, runs)
            {
                continue;
            }
            // No mod moved the hand (always so without one): no matrices to build.
            let [x, y, z] = render.translation;
            let [pitch, yaw, roll] = render.rotation;
            let pose = [x, y, z, pitch, yaw, roll, render.scale];
            let to_world = if pose == [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0] {
                to_world
            } else {
                to_world * hand_pose_matrix(pose)
            };
            // The main hand on its arm, the off hand on the other one.
            let left = self.client.settings.main_hand_left != (hand == Hand::Off);
            let Some(stack) = item else {
                // renderArmWithItem: only the main hand's empty arm shows,
                // on the main arm (the left one with the main hand set to
                // left), and not while the player is invisible.
                if hand == Hand::Off || self.own_invisible(lp) {
                    continue;
                }
                // renderPlayerArm
                let m = to_world
                    * sunrise_client::first_person::player_arm_pose(left, inverse_height, attack);
                runs.push((out.len() as u32, 0));
                self.first_person_arm(lp, left, m, packed, a, out);
                continue;
            };
            let item_id = self.rendered_item_id(&stack.item);
            if let Some(id) = map_id(&stack) {
                use sunrise_client::first_person::{MapHold, map_arm_poses, one_handed_map_pose};
                let hold = MapHold::of(hand, off_hand_empty);
                // renderOneHandedMap and renderTwoHandedMap: the arms under
                // the map, unless the player is invisible.
                if !self.own_invisible(lp) {
                    runs.push((out.len() as u32, 0));
                    for (arm, pose) in
                        map_arm_poses(hold, left, lp.common.pl.pitch, inverse_height, attack)
                    {
                        self.first_person_arm(lp, arm, to_world * pose, packed, a, out);
                    }
                }
                runs.push((out.len() as u32, item_id));
                match hold {
                    MapHold::TwoHanded => self.two_handed_map_geometry(
                        lp,
                        to_world,
                        attack,
                        inverse_height,
                        id,
                        packed,
                        out,
                    ),
                    MapHold::OneHanded => self.held_map(
                        lp,
                        to_world * one_handed_map_pose(left, inverse_height, attack),
                        id,
                        packed,
                        out,
                    ),
                }
                continue;
            }
            let mut owner = self.player_owner(lp, Some(&stack));
            owner.entity_id = u32::try_from(self.own_entity_id(lp)).ok();
            // The other hand may hold an equal stack: only the used
            // hand's item is in use, only the main hand's selected.
            owner.using_this_item &= used_hand == Some(hand);
            if hand == Hand::Off {
                owner.is_selected = false;
                owner.is_carried = false;
            }
            // The hand renderer's copy of the main hand stack.
            owner.fishing_cast_with_this_item =
                self.main_hand_rod(lp) && self.cast_rod(lp) == Some(&stack);
            let using = owner.using_this_item && owner.use_item_remaining_ticks > 0;
            let ticks_used =
                owner.use_duration as f32 - (owner.use_item_remaining_ticks as f32 - a + 1.0);
            use sunrise_client::first_person::ItemPose;
            use sunrise_gameplay_common::game::item_use_common::ItemUseState;
            let state = using.then(|| self.item_use_state(lp, &stack));
            use sunrise_core::use_animation::UseAnimation;
            let pose = match state {
                Some(ItemUseState::Spear(timing)) => ItemPose::Spear {
                    timing,
                    time_held: ticks_used,
                    ticks_since_hit: self.kinetic_hit_ticks(lp, a),
                },
                Some(ItemUseState::Other(UseAnimation::Bow)) => ItemPose::Bow { ticks_used },
                Some(ItemUseState::Other(UseAnimation::Crossbow)) | None
                    if &*stack.item == "minecraft:crossbow"
                        || state.map(ItemUseState::animation) == Some(UseAnimation::Crossbow) =>
                {
                    let charged = stack.data().is_some_and(|d| !d.charged.is_empty());
                    ItemPose::Crossbow {
                        ticks_used: (using && !charged).then_some(ticks_used),
                        charge_duration: owner.crossbow_charge_duration as f32,
                        // Only the main hand turns a charged crossbow aside.
                        charged: charged && hand == Hand::Main,
                    }
                }
                Some(ItemUseState::Other(UseAnimation::Trident)) => {
                    ItemPose::Trident { ticks_used }
                }
                // ItemUseAnimation.BRUSH: applyBrushTransform.
                Some(ItemUseState::Other(UseAnimation::Brush)) => ItemPose::Brush {
                    remaining: owner.use_item_remaining_ticks as f32,
                    partial: a,
                },
                Some(ItemUseState::Other(animation)) => use_pose(
                    animation,
                    owner.use_item_remaining_ticks as f32,
                    owner.use_duration as f32,
                    a,
                ),
                _ if spinning => ItemPose::SpinAttack,
                // ItemInHandRenderer: a STAB swing of this hand jabs.
                _ if lp
                    .common
                    .pl
                    .swing
                    .current
                    .is_some_and(|c| c.hand == hand && c.animation.kind == 2) =>
                {
                    ItemPose::Stab
                }
                _ => ItemPose::Swing,
            };
            let m = to_world
                * sunrise_client::first_person::item_pose(left, inverse_height, attack, pose);
            // Seeded by the player id plus the context ordinal.
            let (context, seed) = if left {
                (
                    sunrise_assets::item_model::DisplayContext::FirstPersonLeftHand,
                    3,
                )
            } else {
                (
                    sunrise_assets::item_model::DisplayContext::FirstPersonRightHand,
                    4,
                )
            };
            let cit_hand = if hand == Hand::Off {
                sunrise_client::cit::Hand::Off
            } else {
                sunrise_client::cit::Hand::Main
            };
            let state =
                self.resolve_item_in_hand(lp, &stack, context, Some(&owner), seed, cit_hand);
            runs.push((out.len() as u32, item_id));
            let light = lp.common.lv.world.light(
                eye[0].floor() as i32,
                eye[1].floor() as i32,
                eye[2].floor() as i32,
            );
            self.submit_item_world(lp, &state, m, block_entity_render::vertex_light(light), out);
        }
        // The hand has its own submit storage, which never uses improved
        // transparency (`LevelRenderer` alone calls `setUseImprovedTransparency`):
        // a held player head stays classic.
        for vertex in out.iter_mut() {
            vertex.layer &= !sunrise_client::gfx::OIT_ENTITY;
        }
    }
    /// WeatherEffectRenderer: rain then snow columns into `rain`, both buffers cleared first.
    pub(in crate::game::client_side) fn weather_geometry_into(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        camera: glam::DVec3,
        alpha: f64,
        rain: &mut Vec<sunrise_client::weather::Vertex>,
        snow_vertices: &mut Vec<sunrise_client::weather::Vertex>,
    ) {
        use sunrise_client::weather;
        rain.clear();
        snow_vertices.clear();
        let (intensity, _) = self.weather_levels(lp, alpha as f32);
        if intensity <= 0.0 {
            return;
        }
        let atlas = &self.client.gui.atlas;
        let (Some(rain_tex), Some(snow_tex)) = (
            atlas.sprites.get("environment/rain").copied(),
            atlas.sprites.get("environment/snow").copied(),
        ) else {
            return;
        };
        let (cx, cy, cz) = (
            camera.x.floor() as i32,
            camera.y.floor() as i32,
            camera.z.floor() as i32,
        );
        // The 32x32 direction table supports at most a 15-block radius.
        let radius = self.client.settings.weather_radius.clamp(0, 15);
        let eye = camera.to_array();
        let sea_level = self.weather_sea_level(lp);
        let biome_zoom = self.client.streaming.biome_zoom;
        let biomes = world_biomes!(self.common);
        // Saturation keeps extreme camera coordinates from overflowing the loop.
        for z in cz.saturating_sub(radius)..=cz.saturating_add(radius) {
            for x in cx.saturating_sub(radius)..=cx.saturating_add(radius) {
                let top = self.rain_height(lp, x, z);
                let y0 = cy.saturating_sub(radius).max(top);
                let y1 = cy.saturating_add(radius).max(top);
                if y1 == y0 {
                    continue;
                }
                let Some(snow) = precipitation_at(
                    &lp.common.lv.world,
                    biomes,
                    biome_zoom,
                    BlockPos::new(x, cy, z),
                    sea_level,
                ) else {
                    continue;
                };
                let parameters = self.client.weather_parameters.get(x, z);
                let light = lp.common.lv.world.light(x, top.max(cy), z);
                let coords = i32::from(light & 15) << 4 | i32::from(light >> 4) << 20;
                // Only light brightening is needed here; UV phases stay zero.
                let lc = if snow {
                    let (block, sky) = (coords >> 4 & 15, coords >> 20 & 15);
                    ((block * 3 + 15) / 4) << 4 | ((sky * 3 + 15) / 4) << 20
                } else {
                    coords
                };
                let column = weather::Column {
                    x,
                    z,
                    bottom_y: y0,
                    top_y: y1,
                    u_offset: 0.0,
                    v_offset: 0.0,
                    light_coords: lc,
                };
                let r = if snow { snow_tex } else { rain_tex };
                let vertices = weather::vertices(
                    &column,
                    parameters,
                    snow,
                    eye,
                    radius,
                    intensity,
                    [r.u0, r.v0, r.u1 - r.u0, r.v1 - r.v0],
                );
                if snow {
                    snow_vertices.extend(vertices);
                } else {
                    rain.extend(vertices);
                }
            }
        }
        // Vanilla draws every rain column before the snow ones.
        rain.append(snow_vertices);
    }
}

// `destroy_stage_0` .. `destroy_stage_9`: the sprite name by stage, so the
// lookup does not format a string per crack.
const DESTROY_STAGES: [&str; 10] = [
    "block/destroy_stage_0",
    "block/destroy_stage_1",
    "block/destroy_stage_2",
    "block/destroy_stage_3",
    "block/destroy_stage_4",
    "block/destroy_stage_5",
    "block/destroy_stage_6",
    "block/destroy_stage_7",
    "block/destroy_stage_8",
    "block/destroy_stage_9",
];
// `ModelBakery.DESTROY_STAGES_OIT`: with improved transparency the cracks are
// ordinary translucent quads (`OIT_CRUMBLING`) and use their own sprites.
const DESTROY_STAGES_OIT: [&str; 10] = [
    "block/destroy_oit_stage_0",
    "block/destroy_oit_stage_1",
    "block/destroy_oit_stage_2",
    "block/destroy_oit_stage_3",
    "block/destroy_oit_stage_4",
    "block/destroy_oit_stage_5",
    "block/destroy_oit_stage_6",
    "block/destroy_oit_stage_7",
    "block/destroy_oit_stage_8",
    "block/destroy_oit_stage_9",
];

/// The sky's frame for a body at `angle`: rotated Y -90, then X by the angle.
fn celestial_frame(angle: f32) -> glam::Mat4 {
    glam::Mat4::from_rotation_y(-90.0f32 * sunrise_core::geometry::trig::DEG_TO_RAD)
        * glam::Mat4::from_rotation_x(angle * sunrise_core::geometry::trig::DEG_TO_RAD)
}

/// The sun's quad, then the moon's (its phase's sprite `moon`), in `color`, with what each
/// quad is. A body whose sprite is missing is left out, quad and entry alike, so the moon's
/// quad may come first.
fn celestial_bodies(
    sprites: &std::collections::HashMap<String, sunrise_client::hud::Rect>,
    sky: &sunrise_level::environment::Sky,
    moon: &str,
    color: u32,
) -> (Vec<Vertex>, Vec<CelestialBody>) {
    let mut out = Vec::new();
    let mut bodies = Vec::new();
    let mut body = |name: &str, angle: f32, size: f32, kind: CelestialBody| {
        let Some(r) = sprites.get(name).copied() else {
            return;
        };
        bodies.push(kind);
        let moon = kind == CelestialBody::Moon;
        // How brightly HDR output lets the body shine (mesher::hdr_tier):
        // the moon at the low tier, not the sun's.
        let tier = if moon {
            sunrise_client::mesher::LOW
        } else {
            sunrise_client::mesher::VERY_BRIGHT
        };
        let m = celestial_frame(angle);
        let corners = [(-size, -size), (size, -size), (size, size), (-size, size)];
        // buildCelestialQuad (sun) vs buildMoonPhases: the moon's UVs run
        // the other way round.
        let uv = if moon {
            [[r.u1, r.v1], [r.u0, r.v1], [r.u0, r.v0], [r.u1, r.v0]]
        } else {
            [[r.u0, r.v0], [r.u1, r.v0], [r.u1, r.v1], [r.u0, r.v1]]
        };
        for ((x, z), uv) in corners.iter().zip(uv) {
            let p = m.transform_point3(glam::Vec3::new(*x, 100.0, *z));
            out.push(Vertex {
                normal: [0; 4],
                pos: p.to_array(),
                uv,
                layer: 2 | u32::from(tier) << 16,
                color,
                light: 0,

                glint_uv: [0.0, 0.0],
            });
        }
    };
    body(
        "environment/celestial/sun",
        sky.sun_angle,
        30.0,
        CelestialBody::Sun,
    );
    body(moon, sky.moon_angle, 20.0, CelestialBody::Moon);
    (out, bodies)
}

/// The crack sprites drawn: with improved transparency vanilla's own OIT set.
fn crack_stage_names(improved_transparency: bool) -> &'static [&'static str; 10] {
    if improved_transparency {
        &DESTROY_STAGES_OIT
    } else {
        &DESTROY_STAGES
    }
}

/// The crack's sprite size (and stage 0's origin) the crumbling shaders read: of the set drawn,
/// as a resource pack may replace one set and not the other (a 32x pack's `destroy_stage_*`
/// beside vanilla's 16x `destroy_oit_stage_*`, #11164).
pub(in crate::game::client_side) fn crumbling_sprite(
    sprites: &std::collections::HashMap<String, sunrise_client::hud::Rect>,
    improved_transparency: bool,
) -> [f32; 4] {
    sprites
        .get(crack_stage_names(improved_transparency)[0])
        .map_or([0.0; 4], |r| [r.u0, r.v0, r.u1 - r.u0, r.v1 - r.v0])
}

#[cfg(test)]
mod crumbling_sprite_tests {
    use super::*;

    #[test]
    fn the_crack_takes_the_size_of_the_set_it_draws() {
        let rect = |u0: f32, size: f32| sunrise_client::hud::Rect {
            u0,
            v0: 0.0,
            u1: u0 + size,
            v1: size,
            w: 16,
            h: 16,
        };
        // A pack's 32x destroy stages beside vanilla's 16x OIT stages, in a 1024-wide atlas.
        let sprites = std::collections::HashMap::from([
            ("block/destroy_stage_0".to_owned(), rect(0.0, 32.0 / 1024.0)),
            (
                "block/destroy_oit_stage_0".to_owned(),
                rect(0.5, 16.0 / 1024.0),
            ),
        ]);
        assert_eq!(
            crumbling_sprite(&sprites, false),
            [0.0, 0.0, 32.0 / 1024.0, 32.0 / 1024.0]
        );
        assert_eq!(
            crumbling_sprite(&sprites, true),
            [0.5, 0.0, 16.0 / 1024.0, 16.0 / 1024.0]
        );
    }
}

/// `celestial_bodies`: each quad comes with what it is, and a body whose sprite is missing
/// leaves out its quad and its entry alike, so the moon alone is the first quad.
#[cfg(test)]
mod celestial_body_tests {
    use super::*;
    use sunrise_client::gfx::CelestialBody::{Moon, Sun};

    const SUN: &str = "environment/celestial/sun";
    const MOON: &str = "environment/celestial/moon/full_moon";

    /// The quads and bodies with a sprite for each of `names`; the sun's sprite starts at u 0.25,
    /// the moon's at 0.5.
    fn bodies(names: &[&str]) -> (Vec<[f32; 2]>, Vec<sunrise_client::gfx::CelestialBody>) {
        let rect = |u0: f32| sunrise_client::hud::Rect {
            u0,
            v0: 0.0,
            u1: u0 + 0.125,
            v1: 0.125,
            w: 16,
            h: 16,
        };
        let sprites = names
            .iter()
            .map(|&name| (name.to_owned(), rect(if name == SUN { 0.25 } else { 0.5 })))
            .collect();
        let sky = sunrise_level::environment::Sky::default();
        let (quads, bodies) = celestial_bodies(&sprites, &sky, MOON, u32::MAX);
        assert_eq!(quads.len(), bodies.len() * 4, "one entry a quad");
        (quads.iter().step_by(4).map(|v| v.uv).collect(), bodies)
    }

    #[test]
    fn the_sun_then_the_moon() {
        // The moon's UVs run the other way round: its first corner is (u1, v1).
        assert_eq!(
            bodies(&[SUN, MOON]),
            (vec![[0.25, 0.0], [0.625, 0.125]], vec![Sun, Moon])
        );
    }

    #[test]
    fn the_moon_alone_is_the_first_quad_and_the_moon() {
        assert_eq!(bodies(&[MOON]), (vec![[0.625, 0.125]], vec![Moon]));
    }

    #[test]
    fn the_sun_alone_is_the_sun() {
        assert_eq!(bodies(&[SUN]), (vec![[0.25, 0.0]], vec![Sun]));
    }

    #[test]
    fn no_sprite_no_body() {
        assert_eq!(bodies(&[]), (vec![], vec![]));
    }
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
