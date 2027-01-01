use crate::game::ClientGame;
use crate::game::client_side::api_values_client::mod_bar_value;
use crate::game::client_side::replicas::{ReplicaColumn, ReplicaId};
use mod_api::EntityId;
use sunrise_client::{hud::HudBatch, hud_layout, hud_overlays, mesher::Vertex};
use sunrise_client_gameplay::dragon_render::{
    dissolve_color, dissolve_mask, dragon_ray_count, dragon_rays,
};
use sunrise_core::{
    geometry::{Aabb, Vec3, trig},
    jmath,
    random::{EntityRandom, RandomSource},
};
use sunrise_gameplay_common::game::dragon_common::{
    Dragon, PART_SIZES, Phase, dragon_part_id, dragon_part_index, saved_dragon_death_time,
    saved_dragon_phase,
};
use sunrise_level::particle_options::{ParticleOptions, ParticleType};
use sunrise_sim::store::entity_store::FamilyBody;
use sunrise_sim::store::family::Family;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::occupant::ClientOccupant;

/// `DragonLandingPhase.doClientTick` and `DragonSittingFlamingPhase.doClientTick`:
/// the dragon-breath particles one tick of `doClientTick` spawns at the head, as
/// (position, velocity) pairs. `look` is `EnderDragon.getHeadLookVector(1)`
/// normalised, `head` the head part's centre (`getY(0.5)`), `motion` the
/// dragon's `getDeltaMovement`, and `random` the stream the jitter comes from.
/// Both phases rotate `look` by a quarter turn and throw the result away, so
/// every puff of a fan leaves along the same line; a flaming dragon walks down
/// that line in six steps.
pub(in crate::game) fn breath_puffs(
    phase: &Phase,
    look: [f64; 3],
    head: [f64; 3],
    motion: [f64; 3],
    random: &mut EntityRandom,
) -> Vec<([f64; 3], [f64; 3])> {
    // A puff's start: the head's centre jittered by `nextGaussian() / 2`.
    let jitter = |random: &mut EntityRandom| {
        [
            head[0] + random.next_gaussian() / 2.0,
            head[1] + random.next_gaussian() / 2.0,
            head[2] + random.next_gaussian() / 2.0,
        ]
    };
    match phase {
        // Eight a tick, along `-look * 0.08F` (0.3 for the vertical part) plus
        // the dragon's own motion.
        Phase::Landing { .. } => (0..8)
            .map(|_| {
                (
                    jitter(random),
                    [
                        -look[0] * f64::from(0.08_f32) + motion[0],
                        -look[1] * f64::from(0.3_f32) + motion[1],
                        -look[2] * f64::from(0.08_f32) + motion[2],
                    ],
                )
            })
            .collect(),
        // Every second tick of the first ten: eight starts, each a fan of six
        // puffs down the look line, the vertical part of the speed once.
        Phase::Flaming { ticks } if ticks % 2 == 0 && *ticks < 10 => {
            let mut puffs = Vec::with_capacity(48);
            for _ in 0..8 {
                let at = jitter(random);
                for j in 0..6 {
                    let j = f64::from(j);
                    puffs.push((
                        at,
                        [
                            -look[0] * f64::from(0.08_f32) * j,
                            -look[1] * f64::from(0.6_f32),
                            -look[2] * f64::from(0.08_f32) * j,
                        ],
                    ));
                }
            }
            puffs
        }
        _ => Vec::new(),
    }
}

/// The keys of every dragon the client level holds (`ClientLevel` holds any number).
fn dragon_keys(lp: &crate::game::ClientTurn) -> Vec<EntityKey> {
    lp.common
        .lv
        .bodies
        .dragons
        .iter()
        .map(|(key, _)| key)
        .collect()
}

/// A world dragon's wire id, position, previous position, yaw, and liveness from its replica.
#[derive(Clone, Copy)]
struct DragonPose {
    id: u32,
    pos: Vec3,
    old_pos: Vec3,
    yaw: f32,
    alive: bool,
}

/// Detached GUI dragon state, without dragon parts or entity seeds.
#[derive(Clone, Copy, Debug)]
pub(in crate::game) struct DragonPreview {
    flap: f32,
    sitting: bool,
    hurt_time: i32,
    death_time: i32,
    posed: Option<PosedDragon>,
}

const DRAGON_DEATH_TICKS: i32 = 200;

fn posed_death(preview: &DragonPreview, existing: bool, partial: f32) -> f32 {
    match preview.death_time {
        ..=0 => 0.0,
        ticks if existing => ticks as f32 + partial,
        ticks => ticks.min(DRAGON_DEATH_TICKS) as f32 + partial,
    }
}

#[derive(Clone, Copy, Debug)]
struct PosedDragon {
    light: u32,
    death: f32,
}

fn model_quads(part: &sunrise_client::mobs::Part) -> usize {
    part.polygons.len() + part.children.iter().map(model_quads).sum::<usize>()
}

impl DragonPreview {
    pub(in crate::game) fn from_dragon(d: &Dragon) -> Self {
        Self {
            flap: d.flap,
            sitting: d.phase.sitting(),
            hurt_time: d.hurt_time,
            death_time: d.death_time,
            posed: None,
        }
    }

    /// Build a detached preview from saved dragon NBT, discarding position and orientation.
    pub(in crate::game) fn from_nbt(data: &sunrise_core::nbt::Compound) -> Self {
        let phase =
            saved_dragon_phase(data.get(&sunrise_core::nbt::JavaString::from("DragonPhase")))
                .unwrap_or(Phase::Hover { target: None });
        let death_time = saved_dragon_death_time(
            data.get(&sunrise_core::nbt::JavaString::from("DragonDeathTime")),
        )
        .unwrap_or(0);
        Self {
            flap: 0.0,
            sitting: phase.sitting(),
            hurt_time: 0,
            death_time,
            posed: None,
        }
    }
}

/// GUI dragon body yaw, relative head yaw, and head pitch in degrees.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::game) struct GuiDragonLook {
    pub body_yaw: f32,
    pub head_yaw: f32,
    pub head_pitch: f32,
}

impl ClientGame<'_> {
    /// The boss bars' draws on a `w` x `h` GUI.
    pub fn boss_bar_draws(
        &self,
        lp: &crate::game::ClientTurn,
        w: i32,
        h: i32,
    ) -> Vec<hud_layout::GuiDraw> {
        let now = sunrise_client::boss_overlay::now_millis();
        let bars = self.client.boss_overlay.bars(now);
        // NeoForge's `CustomizeGuiOverlayEvent.BossEventProgress`, asked per
        // bar only while a mod listens.
        let customized = mod_api::__private::listened(mod_api::HookId::CustomizeBossEventProgress);
        hud_overlays::boss_overlay(w, h, &bars, &self.client.gui.atlas.font, |index, at| {
            let Some(bar) = customized
                .then(|| self.client.boss_overlay.mod_bar(index, now))
                .flatten()
            else {
                return true;
            };
            let Ok(bar) = mod_bar_value(&bar) else {
                return true;
            };
            let mut cancel = false;
            self.native_customize_boss_event_progress(
                lp,
                &bar,
                &mut at.x,
                &mut at.y,
                &mut at.increment,
                &mut cancel,
            );
            !cancel
        })
    }
    /// `BossHealthOverlay.shouldPlayMusic`.
    pub(in crate::game::client_side) fn boss_music(&self) -> bool {
        self.client.boss_overlay.should_play_music()
    }
    /// `EnderDragonRenderer.submit` and `EnderDragonModel.setupAnim`, from the real dragon's slot.
    pub(in crate::game::client_side) fn dragon_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        key: EntityKey,
        d: &Dragon,
        camera: glam::DVec3,
        alpha: f64,
        out: &mut Vec<Vertex>,
        additive: &mut Vec<Vertex>,
    ) {
        let Some(pose) = self.dragon_pose(key) else {
            return;
        };
        self.dragon_geometry_as::<false>(
            lp,
            Some((d, pose)),
            DragonPreview::from_dragon(d),
            (camera, alpha),
            GuiDragonLook::default(),
            out,
            additive,
        );
    }

    /// Draws the full-bright GUI dragon body and additive eyes at the supplied orientation.
    #[inline(always)]
    pub(in crate::game) fn gui_dragon_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        preview: DragonPreview,
        look: GuiDragonLook,
        out: &mut Vec<Vertex>,
        eyes: &mut Vec<Vertex>,
    ) {
        self.dragon_geometry_as::<true>(
            lp,
            None,
            preview,
            (glam::DVec3::ZERO, 1.0),
            look,
            out,
            eyes,
        );
    }

    /// Posed GUI draw; callers use `posed_dragon_quads` before allocating either vertex buffer.
    pub(in crate::game) fn posed_dragon_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        preview: DragonPreview,
        existing: Option<(EntityKey, &Dragon)>,
        partial: f64,
        light: u32,
        out: &mut Vec<Vertex>,
        additive: &mut Vec<Vertex>,
    ) {
        let partial = partial as f32;
        let death = posed_death(&preview, existing.is_some(), partial);
        let posed = PosedDragon { light, death };
        let world = existing.and_then(|(key, d)| self.dragon_pose(key).map(|pose| (d, pose)));
        self.dragon_geometry_as::<true>(
            lp,
            world,
            DragonPreview {
                posed: Some(posed),
                hurt_time: 0,
                ..preview
            },
            (glam::DVec3::ZERO, f64::from(partial)),
            GuiDragonLook::default(),
            out,
            additive,
        );
        if let Some((d, pose)) = world
            && let Some(k) = d.nearest_crystal
            && let Some(c) = lp.common.lv.bodies.crystals.get(k)
            && let Some(cb) = self.client.replica_store.view().base(k)
        {
            let p = cb.position();
            let at = pose.old_pos.lerp(pose.pos, f64::from(partial));
            let bob = f64::from(sunrise_client::end_crystal::y(c.time as f32 + partial));
            let to = glam::DVec3::new(p.x - at.x, p.y + bob - at.y, p.z - at.z);
            self.crystal_beam(
                glam::DVec3::ZERO,
                to,
                d.ticks as f32 + partial,
                glam::DVec3::ZERO,
                out,
            );
        }
    }

    /// Exact upper bound used by posed callers before reserving scratch vertex buffers.
    pub(in crate::game) fn posed_dragon_quads(
        &self,
        lp: &crate::game::ClientTurn,
        preview: &DragonPreview,
        existing: Option<(EntityKey, &Dragon)>,
        partial: f64,
    ) -> (usize, usize) {
        let Some(model) = self.client.dragon_model.as_ref() else {
            return (0, 0);
        };
        let death = posed_death(preview, existing.is_some(), partial as f32);
        let model = model_quads(model);
        let glow = self.dragon_emissive_sprite().is_some()
            && !(death > 0.0
                && self
                    .dragon_sprite("entity/enderdragon/dragon_exploding")
                    .is_some());
        let beam = existing.is_some_and(|(_, d)| {
            d.nearest_crystal.is_some_and(|i| {
                lp.common.lv.bodies.crystals.get(i).is_some()
                    && self.client.replica_store.view().base(i).is_some()
            })
        });
        let rays = if death > 0.0 {
            dragon_ray_count(death / 200.0).saturating_mul(3)
        } else {
            0
        };
        (
            model
                .saturating_mul(1 + usize::from(glow))
                .saturating_add(8 * usize::from(beam)),
            model.saturating_add(rays),
        )
    }

    fn dragon_sprite(&self, name: &str) -> Option<[f32; 4]> {
        self.client
            .gui
            .atlas
            .sprites
            .get(name)
            .map(|r| [r.u0, r.v0, r.u1, r.v1])
    }

    fn dragon_emissive_sprite(&self) -> Option<[f32; 4]> {
        self.client_res()
            .client_mob_data()
            .emissive
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .overlay("entity/enderdragon/dragon")
            .and_then(|name| self.dragon_sprite(name))
    }

    /// The replica pose of the dragon at `key`, for drawing it in the world.
    fn dragon_pose(&self, key: EntityKey) -> Option<DragonPose> {
        let store = self.client.replica_store.view();
        let base = store.base(key)?;
        let live = self.client.replicas.live_pose(key)?;
        let alive = !store.body(key).is_some_and(FamilyBody::is_dead_or_dying);
        Some(DragonPose {
            id: self.client.replicas.wire_of_key(key)?.get(),
            pos: base.position(),
            old_pos: live.old_pos,
            yaw: base.yaw,
            alive,
        })
    }

    /// `dragon_geometry` specialised by `GUI` so world draws drop GUI branches and add no slot.
    #[inline(always)]
    fn dragon_geometry_as<const GUI: bool>(
        &self,
        lp: &crate::game::ClientTurn,
        world: Option<(&Dragon, DragonPose)>,
        preview: DragonPreview,
        view: (glam::DVec3, f64),
        gui: GuiDragonLook,
        out: &mut Vec<Vertex>,
        additive: &mut Vec<Vertex>,
    ) {
        let (camera, alpha) = view;
        let posed = preview.posed;
        let Some(model) = self.client.dragon_model.as_ref() else {
            return;
        };
        let a = alpha as f32;
        let sprite = |n: &str| {
            self.client
                .gui
                .atlas
                .sprites
                .get(n)
                .map(|r| [r.u0, r.v0, r.u1, r.v1])
        };
        let (Some(skin), Some(eyes)) = (
            sprite("entity/enderdragon/dragon"),
            sprite("entity/enderdragon/dragon_eyes"),
        ) else {
            return;
        };
        let pos = match world {
            Some((d, w)) if !GUI => {
                let p = w.old_pos.lerp(w.pos, alpha);
                let pos = glam::DVec3::new(p.x, p.y, p.z);
                self.run_stock_render_state_modifiers(lp, "minecraft:ender_dragon", w.id, || {
                    super::native_render_state_modifiers::basic_entity_render_state(
                        w.id,
                        a,
                        d.ticks as f32 + a,
                        w.yaw,
                        0.0,
                        pos.to_array(),
                        [16.0, 8.0],
                        8.0 * 0.85,
                        camera,
                    )
                });
                pos
            }
            _ => glam::DVec3::ZERO,
        };
        let h = |delay: usize| match world {
            Some((d, w)) if !GUI => d.sample_lerp(delay, if w.alive { a } else { 0.0 }),
            _ => (0.0, gui.body_yaw),
        };
        let yr = h(7).1;
        let rot2 = (h(5).0 - h(10).0) as f32;
        let mut base = glam::Mat4::from_translation((pos - camera).as_vec3())
            * glam::Mat4::from_rotation_y(-yr * trig::DEG_TO_RAD)
            * glam::Mat4::from_rotation_x(rot2 * 10.0 * trig::DEG_TO_RAD)
            * glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.0, 1.0))
            * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0))
            * glam::Mat4::from_translation(glam::Vec3::new(0.0, -1.501, 0.0));
        let rays_base = base * glam::Mat4::from_translation(glam::Vec3::new(0.0, -1.0, -2.0));
        // setupAnim.
        let flap = match world {
            Some((d, _)) if !GUI || posed.is_some() => {
                (d.old_flap + (d.flap - d.old_flap) * a) * std::f32::consts::TAU
            }
            _ => preview.flap * std::f32::consts::TAU,
        };
        let sin = |angle: f32| trig::sin(f64::from(angle));
        let cos = |angle: f32| trig::cos(f64::from(angle));
        let mut bounce = sin(flap - 1.0) + 1.0;
        bounce = (bounce * bounce + bounce * 2.0) * 0.05;
        base *=
            glam::Mat4::from_translation(glam::Vec3::new(0.0, (bounce - 2.0) * 16.0, -48.0) / 16.0)
                * glam::Mat4::from_rotation_x(bounce * 2.0 * trig::DEG_TO_RAD);
        let mut poses = sunrise_client::mobs::anim::Poses::new(model);
        poses.get("jaw")[3] = (sin(flap) + 1.0) * 0.2;
        let sitting = preview.sitting;
        let landing = match world {
            Some((d, _)) if !GUI => {
                matches!(d.phase, Phase::Landing { .. } | Phase::Takeoff { .. })
            }
            _ => false,
        };
        let egg_dist = match world {
            Some((_, w)) if !GUI => {
                let p = self.common.podium_top(&lp.common);
                ((p.x - w.pos.x).powi(2) + (p.y - w.pos.y).powi(2) + (p.z - w.pos.z).powi(2)).sqrt()
            }
            _ => 0.0,
        };
        let head_offset = |part: usize, start: (f64, f32), point: (f64, f32)| -> f32 {
            if landing {
                part as f32 / (egg_dist / 4.0).max(1.0) as f32
            } else if sitting {
                part as f32
            } else if part == 6 {
                0.0
            } else {
                (point.0 - start.0) as f32
            }
        };
        let start = h(6);
        let rot2y = sunrise_core::mth::wrap_degrees_f32(h(5).1 - h(10).1);
        let rot = sunrise_core::mth::wrap_degrees_f32(h(5).1 + rot2y / 2.0);
        let deg = trig::DEG_TO_RAD;
        let (mut xx, mut yy, mut zz) = (0.0f32, 20.0f32, -12.0f32);
        for i in 0..5 {
            let point = h(5 - i);
            let pose = poses.get(&format!("neck{i}"));
            let neck_x = cos(i as f32 * 0.45 + flap) * 0.15;
            pose[4] = sunrise_core::mth::wrap_degrees_f32(point.1 - start.1) * deg * 1.5;
            pose[3] = neck_x + head_offset(i, start, point) * deg * 1.5 * 5.0;
            pose[5] = -sunrise_core::mth::wrap_degrees_f32(point.1 - rot) * deg * 1.5;
            pose[0] = xx;
            pose[1] = yy;
            pose[2] = zz;
            let (xr, yrr) = (pose[3], pose[4]);
            xx -= sin(yrr) * cos(xr) * 10.0;
            yy += sin(xr) * 10.0;
            zz -= cos(yrr) * cos(xr) * 10.0;
        }
        let head = poses.get("head");
        head[0] = xx;
        head[1] = yy;
        head[2] = zz;
        if GUI {
            head[4] = sunrise_core::mth::wrap_degrees_f32(gui.head_yaw) * deg;
            head[3] = gui.head_pitch * deg;
            head[5] = 0.0;
        } else {
            let current = h(0);
            head[4] = sunrise_core::mth::wrap_degrees_f32(current.1 - start.1) * deg;
            head[3] = sunrise_core::mth::wrap_degrees_f32(head_offset(6, start, current))
                * deg
                * 1.5
                * 5.0;
            head[5] = -sunrise_core::mth::wrap_degrees_f32(current.1 - rot) * deg;
        }
        poses.get("body")[5] = -rot2y * 1.5 * deg;
        let lw = [0.125 - cos(flap) * 0.2, -0.25, -(sin(flap) + 0.125) * 0.8];
        let lt = (sin(flap + 2.0) + 0.5) * 0.75;
        {
            let p = poses.get("left_wing");
            (p[3], p[4], p[5]) = (lw[0], lw[1], lw[2]);
        }
        poses.get("left_wing_tip")[5] = lt;
        {
            let p = poses.get("right_wing");
            (p[3], p[4], p[5]) = (lw[0], -lw[1], -lw[2]);
        }
        poses.get("right_wing_tip")[5] = -lt;
        for side in ["left", "right"] {
            poses.get(&format!("{side}_hind_leg"))[3] = 1.0 + bounce * 0.1;
            poses.get(&format!("{side}_hind_leg_tip"))[3] = 0.5 + bounce * 0.1;
            poses.get(&format!("{side}_hind_foot"))[3] = 0.75 + bounce * 0.1;
            poses.get(&format!("{side}_front_leg"))[3] = 1.3 + bounce * 0.1;
            poses.get(&format!("{side}_front_leg_tip"))[3] = -0.5 - bounce * 0.1;
            poses.get(&format!("{side}_front_foot"))[3] = 0.75 + bounce * 0.1;
        }
        let mut tail_x = 0.0f32;
        let (mut xx, mut yy, mut zz) = (0.0f32, 10.0f32, 60.0f32);
        let start = h(11);
        for i in 0..12 {
            let point = h(12 + i);
            tail_x += sin(i as f32 * 0.45 + flap) * 0.05;
            let p = poses.get(&format!("tail{i}"));
            p[4] = (sunrise_core::mth::wrap_degrees_f32(point.1 - start.1) * 1.5 + 180.0) * deg;
            p[3] = tail_x + (point.0 - start.0) as f32 * deg * 1.5 * 5.0;
            p[5] = sunrise_core::mth::wrap_degrees_f32(point.1 - rot) * deg * 1.5;
            p[0] = xx;
            p[1] = yy;
            p[2] = zz;
            let (xr, yrr) = (p[3], p[4]);
            yy += sin(xr) * 10.0;
            zz -= cos(yrr) * cos(xr) * 10.0;
            xx -= sin(yrr) * cos(xr) * 10.0;
        }
        let light = match world {
            Some((_, w)) if !GUI => {
                let l = lp.common.lv.world.light(
                    w.pos.x.floor() as i32,
                    w.pos.y.floor() as i32,
                    w.pos.z.floor() as i32,
                );
                (u32::from(l >> 4) * 16) | ((u32::from(l & 15) * 16) << 8)
            }
            // `renderEntityInInventory`: LightTexture.FULL_BRIGHT.
            _ => posed.map_or(sunrise_client::mobs::render::FULL_BRIGHT, |posed| {
                posed.light
            }),
        };
        let death = match world {
            Some((d, _)) if !GUI && d.death_time > 0 => d.death_time as f32 + a,
            _ => posed.map_or(0.0, |posed| posed.death),
        };
        // Dying: DYING_RENDER_TYPE, `entityCutoutDissolve` of the skin with dragon_exploding as
        // the mask, white at `ARGB.white(1 - deathTime / 200)` and no overlay.
        let mask = sprite("entity/enderdragon/dragon_exploding").filter(|_| death > 0.0);
        let (color, overlay) = if mask.is_some() {
            (dissolve_color(death), sunrise_client::gfx::DISSOLVE_OVERLAY)
        } else {
            (0xFFFF_FFFF, u32::from(preview.hurt_time > 0))
        };
        let first = out.len();
        if !GUI {
            self.mark_entity(first, "minecraft:ender_dragon");
            self.mark_motion(first, 0);
        }
        sunrise_client::mobs::render::draw(model, base, &poses, skin, color, light, overlay, out);
        if let Some(mask) = mask {
            dissolve_mask(&mut out[first..], skin, mask);
        }
        // The skin's OptiFine emissive overlay, full bright.
        let glow = self.dragon_emissive_sprite();
        if let Some(glow) = glow.filter(|_| mask.is_none()) {
            let full = sunrise_client::mobs::render::FULL_BRIGHT;
            sunrise_client::mobs::render::draw(model, base, &poses, glow, color, full, 0, out);
        }
        #[cfg(any(test, feature = "test-support"))]
        if let Some((_, w)) = world
            && !GUI
        {
            super::native_render_pair_tests::witness_body(w.id, first, out.len());
        }
        // RenderTypes.eyes: the glowing eyes, added on top.
        let first_eye = additive.len();
        sunrise_client::mobs::render::draw(
            model,
            base,
            &poses,
            eyes,
            0xFFFF_FFFF,
            240 | 240 << 8,
            0,
            additive,
        );
        // `RenderTypes.eyes` has an `OitPipelineSet`: improved transparency
        // moves the tagged quads into its stages (the HDR tier is the eyes'
        // shine, `mobs::render::EYES_TIER`).
        if GUI && posed.is_none() {
            return;
        }
        for v in &mut additive[first_eye..] {
            v.layer = 2
                | sunrise_client::gfx::OIT_ENTITY
                | u32::from(sunrise_client::mesher::BRIGHT) << 16;
        }
        if death > 0.0 {
            let rays = additive.len();
            self.dragon_rays(rays_base, death / 200.0, additive);
            for v in &mut additive[rays..] {
                v.layer |= u32::from(sunrise_client::mesher::VERY_BRIGHT) << 16;
            }
        }
        // The healing beam to the nearest crystal; a posed draw adds its own.
        if let Some((d, _)) = world
            && posed.is_none()
            && let Some(k) = d.nearest_crystal
            && let Some(c) = lp.common.lv.bodies.crystals.get(k)
            && let Some(cb) = self.client.replica_store.view().base(k)
        {
            let cp = cb.position();
            let bob = f64::from(sunrise_client::end_crystal::y(c.time as f32 + a));
            let to = glam::DVec3::new(cp.x, cp.y + bob, cp.z);
            self.crystal_beam(pos, to - pos, self.visual_ticks(lp) as f32 + a, camera, out);
        }
    }
    /// `submitCrystalBeams`: an eight-sided scrolling beam tube from `from` (+2 up) along `delta`.
    pub(in crate::game) fn crystal_beam(
        &self,
        from: glam::DVec3,
        delta: glam::DVec3,
        time: f32,
        camera: glam::DVec3,
        out: &mut Vec<Vertex>,
    ) {
        let Some(s) = self
            .client
            .gui
            .atlas
            .sprites
            .get("entity/end_crystal/end_crystal_beam")
            .copied()
        else {
            return;
        };
        // Like the other layer-6 beams, this is a separate pack material from its body.
        self.mark_stage(out.len(), "NONE");
        let q = |v: f32| (v * 65535.0).round().clamp(0.0, 65535.0) as u32;
        let wrap_light = q(s.v0) | q(s.v1 - s.v0) << 16;
        let (dx, dy, dz) = (delta.x as f32, delta.y as f32, delta.z as f32);
        let horizontal = (dx * dx + dz * dz).sqrt();
        let length = (dx * dx + dy * dy + dz * dz).sqrt();
        let m = glam::Mat4::from_translation(
            (from - camera).as_vec3() + glam::Vec3::new(0.0, 2.0, 0.0),
        ) * glam::Mat4::from_rotation_y(
            -jmath::atan2(f64::from(dz), f64::from(dx)) as f32 - std::f32::consts::FRAC_PI_2,
        ) * glam::Mat4::from_rotation_x(
            -jmath::atan2(f64::from(horizontal), f64::from(dy)) as f32
                - std::f32::consts::FRAC_PI_2,
        );
        let (v0, v1) = (-time * 0.01, length / 32.0 - time * 0.01);
        let (mut last_sin, mut last_cos, mut last_u) = (0.0f32, 0.75f32, 0.0f32);
        let u = |x: f32| s.u0 + (s.u1 - s.u0) * x;
        for i in 1..=8 {
            let a = i as f32 * std::f32::consts::TAU / 8.0;
            let (sin, cos) = (
                trig::sin(f64::from(a)) * 0.75,
                trig::cos(f64::from(a)) * 0.75,
            );
            let uu = i as f32 / 8.0;
            for (p, uv, c) in [
                (
                    glam::Vec3::new(last_sin * 0.2, last_cos * 0.2, 0.0),
                    [u(last_u), v0],
                    0xFF00_0000,
                ),
                (
                    glam::Vec3::new(last_sin, last_cos, length),
                    [u(last_u), v1],
                    0xFFFF_FFFF,
                ),
                (glam::Vec3::new(sin, cos, length), [u(uu), v1], 0xFFFF_FFFF),
                (
                    glam::Vec3::new(sin * 0.2, cos * 0.2, 0.0),
                    [u(uu), v0],
                    0xFF00_0000,
                ),
            ] {
                out.push(Vertex {
                    normal: [0; 4],
                    pos: m.transform_point3(p).to_array(),
                    uv,
                    // HDR output: the healing beam shines (entity.wgsl fs_hdr_mark).
                    layer: 6 | u32::from(sunrise_client::mesher::BRIGHT) << 16,
                    color: c,
                    light: wrap_light,

                    glint_uv: [0.0, 0.0],
                });
            }
            (last_sin, last_cos, last_u) = (sin, cos, uu);
        }
    }
    /// Dragon fireballs as the dragon_fireball sprite facing the camera.
    pub(in crate::game) fn dragon_fireball_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        camera: glam::DVec3,
        alpha: f64,
        out: &mut Vec<Vertex>,
    ) {
        let Some(s) = self
            .client
            .gui
            .atlas
            .sprites
            .get("entity/enderdragon/dragon_fireball")
            .copied()
        else {
            return;
        };
        // DragonFireballRenderer.submit: turned by the camera's orientation.
        let [right, up] = super::billboard_axes(self.camera_orientation(lp));
        let store = self.client.replica_store.view();
        for (key, b) in lp.common.lv.bodies.projectiles.iter() {
            if b.kind != sunrise_sim::projectiles::ProjectileKind::DragonFireball {
                continue;
            }
            let (Some(base), Some(live), Some(wire)) = (
                store.base(key),
                self.client.replicas.live_pose(key),
                self.client.replicas.wire_of_key(key),
            ) else {
                continue;
            };
            if self.hides_as_camera(lp, wire.get()) {
                continue;
            }
            let now = base.position();
            let p = glam::DVec3::new(
                live.old_pos.x + (now.x - live.old_pos.x) * alpha,
                live.old_pos.y + (now.y - live.old_pos.y) * alpha,
                live.old_pos.z + (now.z - live.old_pos.z) * alpha,
            ) - camera;
            // DragonFireballRenderer: scale 2, full bright.
            let h = 1.0;
            for (c, uv) in [
                (p - right * h - up * h, [s.u0, s.v1]),
                (p + right * h - up * h, [s.u1, s.v1]),
                (p + right * h + up * h, [s.u1, s.v0]),
                (p - right * h + up * h, [s.u0, s.v0]),
            ] {
                out.push(Vertex {
                    normal: [0; 4],
                    pos: c.as_vec3().to_array(),
                    uv,
                    layer: 0,
                    color: 0xFFFF_FFFF,
                    light: 240 | 240 << 8,

                    glint_uv: [0.0, 0.0],
                });
            }
        }
    }
    /// Writes the remote dragon's base position and yaw, keeping its pitch.
    fn set_remote_dragon_pose(&mut self, key: EntityKey, position: Vec3, yaw: f32, pitch: f32) {
        let mut edit = self.client.replica_store.edit();
        edit.set_position(ClientOccupant(key), position);
        if let Some((mut live, _)) = edit.turn_view(key) {
            live.set_rotation(yaw, pitch);
        }
        edit.commit();
    }
    /// `DragonLandingPhase.doClientTick`, `DragonSittingFlamingPhase.doClientTick`,
    /// `DragonDeathPhase.doClientTick` and `DragonSittingAttackingPhase.doClientTick`,
    /// which `EnderDragon.aiStep` runs on a client. The first two breathe
    /// dragon breath from the head (their `look.yRot(...)` results are thrown
    /// away in vanilla, so every puff leaves along the same line), the third
    /// puffs an explosion every 10 ticks and the last growls on every tick.
    pub(in crate::game::client_side) fn remote_dragon_phase_tick(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: EntityKey,
    ) {
        let look = self.common.dragon_look_normalised(&lp.common, key);
        let (position, velocity) = {
            let store = self.client.replica_store.view();
            let Some(base) = store.base(key) else {
                return;
            };
            (base.position(), base.velocity)
        };
        let Some(d) = lp.common.lv.bodies.dragons.get_mut(key) else {
            return;
        };
        let head = d.parts[0].0;
        let head_y = head.y + PART_SIZES[0].1 * 0.5;
        let at = [position.x, position.y, position.z];
        // `flameTicks`: the client copy's own counter, advanced before it is read.
        if let Phase::Flaming { ticks } = &mut d.phase {
            *ticks += 1;
        }
        let puffs = breath_puffs(
            &d.phase,
            look,
            [head.x, head_y, head.z],
            [velocity.x, velocity.y, velocity.z],
            &mut d.random,
        );
        let mut emitter = None;
        let mut growl = None;
        match &mut d.phase {
            Phase::Dying { time, .. } => {
                if *time % 10 == 0 {
                    let r = &mut d.random;
                    let o = [
                        f64::from((r.next_float() - 0.5) * 8.0),
                        f64::from((r.next_float() - 0.5) * 4.0),
                        f64::from((r.next_float() - 0.5) * 8.0),
                    ];
                    emitter = Some([at[0] + o[0], at[1] + 2.0 + o[1], at[2] + o[2]]);
                }
                *time += 1;
            }
            Phase::Attacking { .. } => {
                growl = Some(0.8 + d.random.next_float() * 0.3);
            }
            _ => {}
        }
        let breath = ParticleOptions::simple(ParticleType::DragonBreath);
        for (p, v) in puffs {
            self.client.particles.0.add(&breath, p, v);
        }
        if let Some(p) = emitter {
            self.client.particles.0.add(
                &ParticleOptions::simple(ParticleType::ExplosionEmitter),
                p,
                [0.0; 3],
            );
        }
        if let Some(pitch) = growl {
            self.play_audio(
                lp,
                "minecraft:entity.ender_dragon.growl",
                Some(at),
                2.5,
                pitch,
            );
        }
    }
    /// One client tick of every dragon the level holds.
    pub(in crate::game::client_side) fn tick_remote_dragon(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        for key in dragon_keys(lp) {
            self.tick_remote_dragon_at(lp, key);
            let at = self
                .client
                .replica_store
                .view()
                .base(key)
                .map(|base| base.position().components());
            if let (Some(wire), Some(at)) = (self.client.replicas.wire_of_key(key), at) {
                self.pick_section_move(wire.get(), at);
            }
        }
    }
    /// One client tick of the dragon at `key`: its `SteppedInterpolationHandler` step, then its aiStep.
    fn tick_remote_dragon_at(&mut self, lp: &mut crate::game::ClientTurn, key: EntityKey) {
        let (mut position, mut yaw, mut pitch, velocity, health, no_ai) = {
            let store = self.client.replica_store.view();
            let Some(base) = store.base(key) else {
                return;
            };
            let body = store.body(key);
            (
                base.position(),
                base.yaw,
                base.pitch,
                base.velocity,
                body.and_then(FamilyBody::health),
                body.is_some_and(FamilyBody::no_ai),
            )
        };
        let wire = self.client.replicas.wire_of_key(key).map(|w| w.get());
        if let Some(live) = self.client.replicas.live_pose_mut(key) {
            live.old_pos = position;
            live.old_yaw = yaw;
            live.old_pitch = pitch;
        }
        let Some(d) = lp.common.lv.bodies.dragons.get_mut(key) else {
            return;
        };
        if let Some(wire) = wire {
            d.id = wire;
        }
        d.previous = position;
        d.previous_yaw = yaw;
        d.position = position;
        d.yaw = yaw;
        d.pitch = pitch;
        d.velocity = velocity;
        if let Some(health) = health {
            d.health = health;
        }
        d.no_ai = no_ai;
        d.old_flap = d.flap;
        d.ticks += 1;
        d.hurt_time = (d.hurt_time - 1).max(0);
        for part in &mut d.parts {
            part.1 = part.0;
        }
        let step = self
            .client
            .replicas
            .live_pose_mut(key)
            .and_then(|pose| pose.stepped.as_mut())
            .and_then(|handler| handler.interpolate());
        if let Some(at) = step {
            position = Vec3::new(at.position[0], at.position[1], at.position[2]);
            yaw = at.yaw;
            pitch = (at.pitch % 360.0).clamp(-90.0, 90.0); // fallback: Entity.setXRot clamps a pitch, it is not a wire id
        }
        let alive = health.map_or_else(|| d.alive(), |h| h > 0.0);
        if !alive {
            // EnderDragon.tickDeath on a client: it rises, and bursts
            // from tick 180 to 200; the server removes it.
            let Some(d) = lp.common.lv.bodies.dragons.get_mut(key) else {
                return;
            };
            d.death_time += 1;
            let t = d.death_time;
            // `EnderDragon.aiStep` still growls when the phase is not sitting.
            let sitting = d.phase.sitting();
            if (180..=200).contains(&t) {
                let r = &mut d.random;
                let o = [
                    f64::from((r.next_float() - 0.5) * 8.0),
                    f64::from((r.next_float() - 0.5) * 4.0),
                    f64::from((r.next_float() - 0.5) * 8.0),
                ];
                self.client.particles.0.add(
                    &ParticleOptions::simple(ParticleType::ExplosionEmitter),
                    [
                        position.x + o[0],
                        position.y + 2.0 + o[1],
                        position.z + o[2],
                    ],
                    [0.0; 3],
                );
            }
            // deathMove is new Vec3(0.0, 0.1F, 0.0): the float widened.
            let rise = f64::from(0.1_f32);
            position.y += rise;
            for part in &mut d.parts {
                part.0.y += rise;
            }
            d.position = position;
            d.yaw = yaw;
            d.pitch = pitch;
            self.set_remote_dragon_pose(key, position, yaw, pitch);
            // `EnderDragon.aiStep` after `tickDeath`: the client growl is
            // before the `isDeadOrDying` branch, then a dead dragon adds
            // `ParticleTypes.EXPLOSION` every tick. Both use the risen spot.
            let mut growl = None;
            if !sitting {
                d.growl -= 1;
                if d.growl < 0 {
                    // `this.random`: pitch, then `nextInt(200)`, before the puff.
                    let sound_pitch = 0.8 + d.random.next_float() * 0.3;
                    d.growl = 200 + d.random.next_int_bound(200).unwrap_or(0);
                    growl = Some(([position.x, position.y, position.z], sound_pitch));
                }
            }
            if let Some((at, sound_pitch)) = growl {
                self.play_audio(
                    lp,
                    "minecraft:entity.ender_dragon.growl",
                    Some(at),
                    2.5,
                    sound_pitch,
                );
            }
            let Some(d) = lp.common.lv.bodies.dragons.get_mut(key) else {
                return;
            };
            let r = &mut d.random;
            let o = [
                f64::from((r.next_float() - 0.5) * 8.0),
                f64::from((r.next_float() - 0.5) * 4.0),
                f64::from((r.next_float() - 0.5) * 8.0),
            ];
            self.client.particles.0.add(
                &ParticleOptions::simple(ParticleType::Explosion),
                [
                    position.x + o[0],
                    position.y + 2.0 + o[1],
                    position.z + o[2],
                ],
                [0.0; 3],
            );
            return;
        }
        // processFlappingMovement and onFlap: its wing beats, and their sound.
        // Mth.cos(flapTime * 6.2831855F); flapSpeed's `(float) Math.pow(2.0, movement.y)`.
        let Some(d) = lp.common.lv.bodies.dragons.get_mut(key) else {
            return;
        };
        let flap_was = trig::cos(f64::from(d.old_flap * std::f32::consts::TAU));
        let mut flap_speed = 0.2
            / (((velocity.x * velocity.x + velocity.z * velocity.z).sqrt() as f32) * 10.0 + 1.0);
        flap_speed *= jmath::pow(2.0, velocity.y) as f32;
        d.flap += if d.phase.sitting() { 0.1 } else { flap_speed };
        let flap_now = trig::cos(f64::from(d.flap * std::f32::consts::TAU));
        let at = [position.x, position.y, position.z];
        if flap_was <= -0.3 && flap_now >= -0.3 {
            let sound_pitch = 0.8 + lp.common.lv.world.random.get_mut().next_float() * 0.3;
            self.play_audio(
                lp,
                "minecraft:entity.ender_dragon.flap",
                Some(at),
                5.0,
                sound_pitch,
            );
        }
        let Some(d) = lp.common.lv.bodies.dragons.get_mut(key) else {
            return;
        };
        if !d.phase.sitting() {
            d.growl -= 1;
            if d.growl < 0 {
                d.growl = 200 + d.random.next_int_bound(200).unwrap_or(0);
                let sound_pitch = 0.8 + lp.common.lv.world.random.get_mut().next_float() * 0.3;
                self.play_audio(
                    lp,
                    "minecraft:entity.ender_dragon.growl",
                    Some(at),
                    2.5,
                    sound_pitch,
                );
            }
        }
        // checkCrystals' search runs on a client too (the healing beam).
        let search = lp
            .common
            .lv
            .bodies
            .dragons
            .get_mut(key)
            .is_some_and(|d| d.random.next_int_bound(10).unwrap_or(1) == 0);
        if search {
            let nearest =
                self.common
                    .nearest_crystal_to_in(&lp.common, &self.client.replica_store, position);
            if let Some(d) = lp.common.lv.bodies.dragons.get_mut(key) {
                d.nearest_crystal = nearest;
            }
        }
        yaw = sunrise_core::mth::wrap_degrees_f32(yaw);
        self.set_remote_dragon_pose(key, position, yaw, pitch);
        let Some(d) = lp.common.lv.bodies.dragons.get_mut(key) else {
            return;
        };
        d.position = position;
        d.yaw = yaw;
        d.pitch = pitch;
        // EnderDragon.aiStep on a client with isNoAi, as on the server.
        if no_ai {
            d.flap = 0.5;
            return;
        }
        d.record();
        self.remote_dragon_phase_tick(lp, key);
        self.common.place_dragon_parts(&mut lp.common);
    }

    /// `BossHealthOverlay.extractRenderState`: whatever `publish_boss_bars`
    /// (or a server's packets) put on this client's overlay.
    pub(in crate::game) fn draw_boss_bars(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
    ) {
        let draws = self.boss_bar_draws(lp, batch.width as i32, batch.height as i32);
        hud_layout::paint(batch, &self.client.gui.atlas, &draws);
    }

    /// `EnderDragonRenderer.submitRays`: untextured, additive death rays.
    pub(in crate::game) fn dragon_rays(&self, base: glam::Mat4, t: f32, out: &mut Vec<Vertex>) {
        dragon_rays(base, t, self.client.gui.atlas.font.white(), out);
    }

    pub(in crate::game) fn client_resident_dragon_part_index(
        &self,
        lp: &crate::game::ClientTurn,
        id: u32,
    ) -> Option<usize> {
        lp.common.lv.bodies.dragons.iter().find_map(|(key, _)| {
            dragon_part_index(self.client.replicas.wire_of_key(key)?.get(), id)
        })
    }

    /// Client-side entity check for `end_crystal_fits` (`EndCrystalItem.useOn`).
    pub(in crate::game) fn client_entity_in(
        &self,
        lp: &crate::game::ClientTurn,
        room: Aabb,
    ) -> bool {
        let touches = |lo: Vec3, hi: Vec3| {
            let (a, b) = (room.min_position(), room.max_position());
            lo.x < b.x && hi.x > a.x && lo.y < b.y && hi.y > a.y && lo.z < b.z && hi.z > a.z
        };
        let store = self.client.replica_store.view();
        let player = !self.common.spectator(&lp.common)
            && lp
                .common
                .pl
                .player
                .as_ref()
                .is_some_and(|p| touches(p.bounds().min_position(), p.bounds().max_position()));
        player
            || lp.common.lv.bodies.crystals.iter().any(|(key, _)| {
                let Some(p) = store.base(key).map(|b| b.position()) else {
                    return false;
                };
                touches(
                    Vec3::new(p.x - 1.0, p.y, p.z - 1.0),
                    Vec3::new(p.x + 1.0, p.y + 2.0, p.z + 1.0),
                )
            })
            || lp.common.lv.bodies.mobs.iter().any(|(key, m)| {
                let Some(p) = store.base(key).map(|b| b.position()) else {
                    return false;
                };
                let w = f64::from(m.width()) / 2.0;
                let h = f64::from(m.height());
                touches(
                    Vec3::new(p.x - w, p.y, p.z - w),
                    Vec3::new(p.x + w, p.y + h, p.z + w),
                )
            })
    }

    /// Client-side dragon retirement: forgets the dragon's and its 8 parts' client sidecars before discard.
    fn client_discard_dragon(&mut self, lp: &mut crate::game::ClientTurn, key: EntityKey) {
        let id = self.client.replicas.wire_of_key(key).map_or(0, |w| w.get());
        if id != 0 || self.client.remote.is_some() {
            for part in 0..8 {
                self.client_forget_entity(lp, dragon_part_id(id, part));
            }
            self.client_forget_entity(lp, id);
        }
        lp.common.lv.bodies.dragons.remove(key);
    }

    /// `handleAddEntity` for `minecraft:ender_dragon`. Its constructor
    /// sets the full health and the hovering phase until the server's
    /// synched data says otherwise.
    pub fn spawn_remote_dragon(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        position: [f64; 3],
        yaw: f32,
    ) {
        let Some(wire) = EntityId::from_wire(id) else {
            return;
        };
        let Some(replica) = self.client.replicas.mint_by_wire(wire) else {
            return;
        };
        let Some(key) = self.client.replicas.resolve_exact(replica) else {
            return;
        };
        let _ = self.spawn_remote_dragon_for(lp, replica, key, position, yaw);
    }

    /// Validates an exact constructing dragon replica, inserts its dragon body, and finishes `Body(Dragon)` placement.
    pub(in crate::game) fn spawn_remote_dragon_for(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        replica: ReplicaId,
        key: EntityKey,
        position: [f64; 3],
        yaw: f32,
    ) -> bool {
        if self.client.replicas.resolve_exact(replica) != Some(key)
            || !self.client.replicas.is_constructing(key)
        {
            return false;
        }
        let at = Vec3::new(position[0], position[1], position[2]);
        let mut d = Dragon::new(at, yaw, sunrise_level::random_source::fresh_entity_random());
        d.id = replica.wire.get();
        d.previous = d.position;
        d.previous_yaw = d.yaw;
        d.phase = Phase::from_id(10);
        lp.common.lv.bodies.dragons.insert(key, d);
        if let Err(err) = self.client.replicas.finish_placement_for(
            replica,
            key,
            ReplicaColumn::Body(Family::Dragon),
        ) {
            log::warn!("Sunrise: finish_placement_for(Dragon) failed: {err}");
            lp.common.lv.bodies.dragons.remove(key);
            return false;
        }
        self.common.place_dragon_parts(&mut lp.common);
        if let Some(d) = lp.common.lv.bodies.dragons.get_mut(key) {
            for part in &mut d.parts {
                part.1 = part.0;
            }
        }
        true
    }

    /// The key of the remote dragon if `id` is it or one of its parts.
    fn remote_dragon_key(&self, lp: &crate::game::ClientTurn, id: i32) -> Option<EntityKey> {
        let uid = id as u32;
        let remote = self.client.remote.is_some();
        lp.common
            .lv
            .bodies
            .dragons
            .iter()
            .map(|(key, _)| key)
            .find(|&key| {
                let wire = self.client.replicas.wire_of_key(key).map_or(0, |w| w.get());
                (wire != 0 || remote) && (wire == uid || dragon_part_index(wire, uid).is_some())
            })
    }

    /// `EnderDragon.onSyncedDataUpdated(DATA_PHASE)`: the phase manager takes the phase the store holds.
    pub(in crate::game) fn remote_dragon_sync_phase(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: EntityKey,
    ) {
        let phase = match self.client.replica_store.view().body(key) {
            Some(FamilyBody::Dragon(body)) => body.phase(),
            _ => return,
        };
        if let Some(d) = lp.common.lv.bodies.dragons.get_mut(key) {
            d.set_phase(Phase::from_id(phase));
        }
    }

    /// `handleSetEntityMotion`: the velocity its wings flap by.
    pub(in crate::game) fn remote_dragon_motion(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        velocity: [f64; 3],
    ) {
        let Some(key) = self.remote_dragon_key(lp, id) else {
            return;
        };
        let mut edit = self.client.replica_store.edit();
        if let Some((mut live, _)) = edit.turn_view(key) {
            live.set_velocity(Vec3::new(velocity[0], velocity[1], velocity[2]));
        }
        edit.commit();
    }

    /// `handleHurtAnimation` and `handleDamageEvent`: the red flash.
    pub(in crate::game) fn remote_dragon_hurt(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
    ) {
        let Some(key) = self.remote_dragon_key(lp, id) else {
            return;
        };
        if let Some(d) = lp.common.lv.bodies.dragons.get_mut(key) {
            // `LivingEntity.handleDamageEvent`: the red flash; the hurt sound is the server's.
            d.hurt_time = 10;
        }
    }

    /// `handleRemoveEntities`, or a crystal removed: the healing beam
    /// keeps pointing at the same crystal.
    pub fn remove_remote_dragon(&mut self, lp: &mut crate::game::ClientTurn, id: i32) {
        let Some(key) = self.client.replicas.key_by_wire_i32(id) else {
            return;
        };
        match self.client.replicas.column_of(key) {
            Some(ReplicaColumn::Body(Family::Dragon)) => {
                self.client_discard_dragon(lp, key);
                return;
            }
            Some(ReplicaColumn::Body(Family::Crystal)) => {}
            _ => return,
        }
        for (_, d) in lp.common.lv.bodies.dragons.iter_mut() {
            if d.nearest_crystal == Some(key) {
                d.nearest_crystal = None;
            }
        }
    }
}
