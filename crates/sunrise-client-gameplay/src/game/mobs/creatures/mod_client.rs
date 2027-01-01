use super::piston_push::Lid;
use super::{Dim, entity_culling::EntityCullDecision, native_mob_draw::PlayerRender};
use crate::game::client_side::replica_effects::{VisualState, display_fire_animation};
use crate::game::client_side::replicas::OwnedPose;
use mod_api::EntityTypeKey;
use sunrise_assets::item_model::DisplayContext;
use sunrise_client::{graphics::EntityCullingMode, mesher::Vertex};
use sunrise_client_render::render_geometry::EntitySpan;
use sunrise_core::{
    geometry::{
        Aabb, Vec3,
        trig::{self, DEG_TO_RAD, Mth},
    },
    position::BlockPos,
    random::RandomSource,
};
use sunrise_game_data::Result;
use sunrise_gameplay_common::game::creatures::MobDrawFrame;
use sunrise_gameplay_common::game::creatures::Skinned;
use sunrise_gameplay_common::game::creatures::is_item_billboard;
use sunrise_gameplay_common::game::creatures::living_draw::LivingFrame;
use sunrise_gameplay_common::game::creatures::thrown_item_axes;
use sunrise_gameplay_common::game::creatures::thrown_item_quad;
use sunrise_gameplay_common::game::creatures::*;
use sunrise_gameplay_common::game::wither_common::skull_kind;
use sunrise_sim::{
    mobs::{Mob, MobEvent, Species, Who},
    projectiles::{Projectile, ProjectileKind},
    store::key::EntityKey,
};

#[path = "living_draw_client.rs"]
pub(in crate::game) mod living_draw;

/// Height-to-width ratio past which a box is degenerate; every vanilla entity stays far below it.
const MAX_FLAME_STACK: f32 = 64.0;

/// `FlameFeatureRenderer`: fire quads stacked up a burning entity's box,
/// turned to the camera around Y, at full block light. `at` is the entity's
/// feet relative to the camera.
pub(in crate::game) fn flame_geometry(
    atlas: &sunrise_client::hud::HudAtlas,
    at: glam::Vec3,
    width: f32,
    height: f32,
    camera_yaw: f32,
    light: u8,
    out: &mut Vec<Vertex>,
) {
    let (Some(fire0), Some(fire1)) = (
        atlas.sprites.get("block/fire_0").copied(),
        atlas.sprites.get("block/fire_1").copied(),
    ) else {
        return;
    };
    let s = width * 1.4;
    let mut h = height / s;
    // A mod-answered degenerate box draws no flames instead of an unbounded quad stack.
    if !(s > 0.0 && h.is_finite() && h <= MAX_FLAME_STACK) {
        return;
    }
    // Mth.rotationAroundAxis(Y, camera.orientation): the camera's turn about Y.
    let turn = glam::Mat3::from_rotation_y(std::f32::consts::PI - camera_yaw * DEG_TO_RAD);
    let lift = 0.3 - (h as i32) as f32 * 0.02;
    let packed = (u32::from(light >> 4) * 16) | ((15 * 16) << 8);
    let (mut r, mut yo, mut zo, mut ss) = (0.5f32, 0.0f32, 0.0f32, 0);
    while h > 0.0 {
        let tex = if ss % 2 == 0 { fire0 } else { fire1 };
        let (mut u0, v0, mut u1, v1) = (tex.u0, tex.v0, tex.u1, tex.v1);
        if ss / 2 % 2 == 0 {
            std::mem::swap(&mut u0, &mut u1);
        }
        for (x, y, uv) in [
            (-r, -yo, [u1, v1]),
            (r, -yo, [u0, v1]),
            (r, 1.4 - yo, [u0, v0]),
            (-r, 1.4 - yo, [u1, v0]),
        ] {
            let p = at + turn * glam::Vec3::new(x, y, zo + lift) * s;
            out.push(Vertex {
                normal: [0; 4],
                pos: p.to_array(),
                uv,
                // HDR output: the flames shine like fire (entity.wgsl fs_hdr_mark).
                layer: u32::from(sunrise_client::mesher::INCANDESCENT) << 16,
                color: 0xFFFF_FFFF,
                light: packed,

                glint_uv: [0.0, 0.0],
            });
        }
        h -= 0.45;
        yo -= 0.45;
        r *= 0.9;
        zo -= 0.03;
        ss += 1;
    }
}

pub(crate) fn resolve_arrow_sprite(
    atlas: &sunrise_client::hud::HudAtlas,
    texture: sunrise_sim::projectiles::ArrowTexture,
) -> Option<sunrise_client::hud::Rect> {
    use sunrise_sim::projectiles::ArrowTexture;
    match texture {
        ArrowTexture::Stock(texture) => atlas.sprites.get(texture).copied(),
        ArrowTexture::Custom(texture) => atlas.sprite_or_missing(texture),
    }
}

impl crate::game::ClientGame<'_> {
    /// Client-side arrow particles and local sounds.
    pub(in crate::game) fn client_arrow_event(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        at: Vec3,
        event: sunrise_sim::entities::arrows::ArrowEvent,
    ) {
        use sunrise_level::particle_options::{ParticleOptions, ParticleType};
        use sunrise_sim::entities::arrows::{ArrowEvent, ArrowParticle};
        let kind = |k| match k {
            ArrowParticle::Bubble => ParticleType::Bubble,
            ArrowParticle::Crit => ParticleType::Crit,
            ArrowParticle::Splash => ParticleType::Splash,
        };
        match event {
            ArrowEvent::Particle {
                kind: k,
                position,
                velocity,
            } => self.client.particles.0.add(
                &ParticleOptions::simple(kind(k)),
                [position.x, position.y, position.z],
                [velocity.x, velocity.y, velocity.z],
            ),
            ArrowEvent::Sound {
                sound,
                volume,
                pitch,
            } => self.play_audio_on(
                lp,
                6,
                arrow_sound_name(sound),
                Some([at.x, at.y, at.z]),
                volume,
                pitch,
            ),
            _ => {}
        }
    }
    /// The level as remote client arrows see it (no server hooks or owner table).
    pub(in crate::game) fn client_arrow_scene<'s>(
        &'s self,
        lp: &'s crate::game::ClientTurn,
        rain: &'s dyn Fn(BlockPos) -> bool,
    ) -> sunrise_sim::entities::arrows::ArrowScene<'s, 's> {
        self.common.arrow_scene_with(&lp.common, rain, None, &())
    }
    pub(in crate::game) fn client_shulker_lid_push(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        shulker: u32,
        area: Aabb,
        delta: [f64; 3],
    ) {
        let lid = Lid::Shulker(shulker);
        let movement = Vec3::new(delta[0], delta[1], delta[2]);
        self.lid_push_local(lp, lid, area, movement);
    }
    pub(in crate::game) fn client_handle_mob_events_reusable(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        events: &mut Vec<MobEvent>,
    ) -> Result<()> {
        self.handle_client_mob_events(lp, events);
        Ok(())
    }
    /// A beam target's centre (half its height), interpolated.
    pub(in crate::game) fn beam_target(
        &self,
        lp: &crate::game::ClientTurn,
        who: Option<Who>,
        alpha: f64,
    ) -> Option<glam::DVec3> {
        match who? {
            Who::Player => {
                let p = lp.common.pl.player.as_ref()?;
                let (a, b) = (self.common.previous_position, p.position);
                Some(glam::DVec3::new(
                    a.x + (b.x - a.x) * alpha,
                    a.y + (b.y - a.y) * alpha + f64::from(p.dimensions.height) * 0.5,
                    a.z + (b.z - a.z) * alpha,
                ))
            }
            Who::Mob(id) => {
                let key = self.client.replicas.key_by_wire_i32(id as i32)?;
                let m = lp.common.lv.bodies.mobs.get(key)?;
                let old = self.client.replicas.old_living(key)?.pos;
                let p = self.client.replica_store.base(key)?.position();
                Some(glam::DVec3::new(
                    old.x + (p.x - old.x) * alpha,
                    old.y + (p.y - old.y) * alpha + f64::from(m.height()) * 0.5,
                    old.z + (p.z - old.z) * alpha,
                ))
            }
        }
    }
    pub fn mob_run_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        frame: &MobDrawFrame<'_>,
        run: &[EntityKey],
        out: &mut Vec<Vertex>,
    ) {
        if frame.precheck {
            self.mob_run::<true>(lp, &frame.living, run, out);
        } else {
            self.mob_run::<false>(lp, &frame.living, run, out);
        }
    }
    pub(in crate::game) fn mob_run<const PRECHECK: bool>(
        &self,
        lp: &crate::game::ClientTurn,
        frame: &LivingFrame<'_>,
        run: &[EntityKey],
        out: &mut Vec<Vertex>,
    ) {
        for &key in run {
            let Some(mob) = lp.common.lv.bodies.mobs.get(key) else {
                continue;
            };
            let Some(pose) = self.replica_owned_pose(key, mob) else {
                continue;
            };
            self.living_geometry::<PRECHECK>(lp, key, &pose, mob, frame, out);
        }
    }
    pub fn begin_mob_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        camera: glam::DVec3,
        alpha: f64,
    ) -> MobDrawFrame<'_> {
        // The coarse mob bounds pay off only in dense async scenes; otherwise,
        // keep the existing exact mesh-culling path.
        let precheck = self.client.settings.sunrise.entity_culling
            == EntityCullingMode::Asynchronous
            && self
                .client
                .occlusion
                .0
                .async_culler
                .as_ref()
                .is_some_and(|culler| culler.camera_is_stationary())
            && self.client.settings.sunrise.entity_culling_precheck != 0
            && lp.common.lv.bodies.mobs.len()
                >= self.client.settings.sunrise.entity_culling_precheck as usize
            && !self.client.occlusion.0.shadow_casters.0
            && mod_api::__private::mods().is_empty();
        self.client.rendered_mobs.set(0);
        // What custom entity model animations read of the frame.
        sunrise_client::mobs::cem_anim::set_frame(sunrise_client::mobs::cem_anim::Frame {
            time: self.level_data.game_time as f64 + alpha,
            day_time: self.common.day_time(&lp.common.lv) as f64 + alpha,
            dimension: match lp.common.lv.dim() {
                Dim::Overworld | Dim::Extra(_) => 0.0,
                Dim::Nether => -1.0,
                Dim::End => 1.0,
            },
            player: lp.common.pl.player.as_ref().map_or(camera.to_array(), |p| {
                [p.position.x, p.position.y, p.position.z]
            }),
            player_rot: [lp.common.pl.pitch, lp.common.pl.yaw],
            paused: self.common.pause,
            first_person: self.client.camera_type.is_first_person(),
            third_person_reversed: self.client.camera_type
                == sunrise_level::camera_math::CameraType::ThirdPersonFront,
            ..Default::default()
        });
        MobDrawFrame {
            precheck,
            living: LivingFrame {
                camera,
                alpha,
                scale: self.view_scale(),
                viewer: self.client_player_team(),
                skinning: self.skinning(),
                listened: self.mob_render_listened(),
                now: std::time::Instant::now(),
            },
        }
    }
    /// Mob models and projectiles for the entity pass.
    /// The renderer's models for the GPU path (`mobs::skin`) this frame, if it
    /// poses entities: a new frame of draws, the store restarted when the
    /// renderer's no longer matches. Once per frame, before any entity draws.
    pub fn begin_skinning(&self) {
        let renderer = self
            .client
            .renderer
            .0
            .as_ref()
            .filter(|r| r.skins_entities());
        match renderer.and_then(|r| r.skinned_models()) {
            Some(stored) => {
                let mut models = self.client.skin_models.0.borrow_mut();
                // Reuse helps CPU-bound crowds, but regressed TAA frame tails in
                // windowed measurements. Keep the original arithmetic with TAA on.
                models.set_rotation_cache_enabled(!self.client.settings.sunrise.taa);
                models.begin(&mut self.client.skin_frame.borrow_mut(), stored);
                models.tagged = renderer.is_some_and(|r| r.skins_tagged());
            }
            None => self.client.skin_frame.borrow_mut().clear_draws(),
        }
    }
    /// Culls one entity's vertices from `entity_start`, counting what it drew
    /// on the GPU path by the corners of `skinned`'s bounds; a culled entity's
    /// posed draws since `skinned`'s mark are taken back.
    pub(in crate::game::client_side) fn cull_skinned(
        &self,
        lp: &crate::game::ClientTurn,
        out: &mut Vec<Vertex>,
        entity_start: usize,
        skinned: Skinned,
    ) {
        let corners = skinned.and_then(|(_, bounds)| bounds);
        if out.len() == entity_start {
            if let Some((lo, hi)) = corners
                && self.cull_entity_camera_bounds(lp, lo, hi)
                && let Some((mark, _)) = skinned
            {
                if self.client.occlusion.0.shadow_casters.0 {
                    let mut frame = self.client.skin_frame.borrow_mut();
                    let end = frame.vertices as usize;
                    sunrise_client::gfx::pack_draw::EntitySpan::hide(
                        &mut frame.spans,
                        mark.2 as usize,
                        end,
                    );
                } else {
                    self.client.skin_frame.borrow_mut().truncate(mark);
                }
            }
            return;
        }
        if let Some((lo, hi)) = corners {
            out.extend([lo, hi].map(|pos| Vertex {
                pos: pos.to_array(),
                ..bytemuck::Zeroable::zeroed()
            }));
        }
        let len = out.len();
        let hidden = self.cull_entity_vertices(lp, out, entity_start);
        if out.len() < len {
            if let Some((mark, _)) = skinned {
                self.client.skin_frame.borrow_mut().truncate(mark);
            }
        } else if corners.is_some() {
            if let Some((mark, _)) = skinned {
                // Previous GPU-only entities can leave zero-length CPU spans at
                // this same offset. Use this query's result, not their metadata.
                if hidden {
                    let mut skin = self.client.skin_frame.borrow_mut();
                    let end = skin.vertices as usize;
                    EntitySpan::hide(&mut skin.spans, mark.2 as usize, end);
                }
            }
            out.truncate(len - 2);
            // The temporary bounds are not real geometry. Keep the culling end marker
            // at the true CPU end before the next entity appends a span there.
            for span in self.client.entity_spans.borrow_mut().iter_mut().rev() {
                if span.start as usize <= out.len() {
                    break;
                }
                span.start = out.len() as u32;
            }
        }
    }
    /// `LivingEntity.makePoofParticles` (entity event 60) about a mob's box.
    pub(in crate::game::client_side) fn death_poof(
        &mut self,
        at: [f64; 3],
        width: f64,
        height: f64,
    ) {
        let options = sunrise_level::particle_options::ParticleOptions::simple(
            sunrise_level::particle_options::ParticleType::Poof,
        );
        for _ in 0..20 {
            let r = self.client.particles.0.level_random();
            let xa = r.next_gaussian() * 0.02;
            let ya = r.next_gaussian() * 0.02;
            let za = r.next_gaussian() * 0.02;
            let x = at[0] + width * (2.0 * r.next_double() - 1.0) - xa * 10.0;
            let y = at[1] + height * r.next_double() - ya * 10.0;
            let z = at[2] + width * (2.0 * r.next_double() - 1.0) - za * 10.0;
            self.client
                .particles
                .0
                .add(&options, [x, y, z], [xa, ya, za]);
        }
    }
    /// `Guardian.aiStep` on a client: two bubbles a tick trailing a guardian
    /// that swims along, and bubbles up the beam to its target. The server
    /// never draws them, so the mob's own random stays untouched.
    pub(in crate::game::client_side) fn guardian_bubbles(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        use sunrise_level::particle_options::{ParticleOptions, ParticleType};
        use sunrise_sim::mobs::guardian;
        use sunrise_sim::store::base::BaseFlags;
        let mut swimming = Vec::new();
        let mut beams = Vec::new();
        for (key, m) in lp.common.lv.bodies.mobs.iter() {
            let Some(base) = self.client.replica_store.base(key) else {
                continue;
            };
            let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, key)
            else {
                continue;
            };
            if !synced.alive() || !matches!(m.species(), Species::Guardian | Species::ElderGuardian)
            {
                continue;
            }
            let Some(old) = self.client.replicas.old_living(key) else {
                continue;
            };
            let p = base.position();
            let at = [p.x, p.y, p.z];
            if m.extra.flag2 && base.flags.contains(BaseFlags::IN_WATER) {
                let (width, height, _) = m.dims();
                swimming.push((at, width, height, m.view_vector(old)));
            }
            if let Some((_, scale)) = guardian::beam(m, 0.0)
                && let Some(t) = self.beam_target(lp, m.ai.target, 1.0)
            {
                beams.push((
                    [at[0], m.eye_y(base), at[2]],
                    [t.x, t.y, t.z],
                    f64::from(scale),
                ));
            }
        }
        let bubble = ParticleOptions::simple(ParticleType::Bubble);
        for (at, width, height, view) in swimming {
            for _ in 0..2 {
                let (x, y, z) = {
                    let r = self.client.particles.0.random();
                    (r.next_double(), r.next_double(), r.next_double())
                };
                let p = [
                    at[0] + width * (2.0 * x - 1.0) * 0.5 - view[0] * 1.5,
                    at[1] + height * y - view[1] * 1.5,
                    at[2] + width * (2.0 * z - 1.0) * 0.5 - view[2] * 1.5,
                ];
                self.client.particles.0.add(&bubble, p, [0.0; 3]);
            }
        }
        for (eye, target, scale) in beams {
            let d = [target[0] - eye[0], target[1] - eye[1], target[2] - eye[2]];
            let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            if length <= 0.0 {
                continue;
            }
            let mut dist = self.client.particles.0.random().next_double();
            while dist < length {
                let r = self.client.particles.0.random();
                dist += 1.8 - scale + r.next_double() * (1.7 - scale);
                let f = dist / length;
                let p = [eye[0] + d[0] * f, eye[1] + d[1] * f, eye[2] + d[2] * f];
                self.client.particles.0.add(&bubble, p, [0.0; 3]);
            }
        }
    }
    /// Handle client-produced `MobEvent` visuals and local movement effects.
    pub fn handle_client_mob_events(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        events: &mut Vec<sunrise_sim::mobs::MobEvent>,
    ) {
        use sunrise_level::particle_options::{ParticleOptions, ParticleType};
        use sunrise_sim::mobs::MobEvent;
        for event in events.drain(..) {
            match event {
                MobEvent::Sound(name, at, volume, pitch) => {
                    let id = if name.contains(':') {
                        name.to_owned()
                    } else {
                        format!("minecraft:{name}")
                    };
                    self.play_audio(lp, &id, Some(at), volume, pitch);
                }
                MobEvent::SoundId(name, at, volume, pitch) => {
                    self.play_audio(lp, &name, Some(at), volume, pitch);
                }
                MobEvent::ProfessionWorkSound(name, at, volume, pitch) => {
                    self.play_audio(lp, &name, Some(at), volume, pitch);
                }
                MobEvent::LocalSound(name, at, volume, pitch) => {
                    let id = if name.contains(':') {
                        name.to_owned()
                    } else {
                        format!("minecraft:{name}")
                    };
                    self.play_audio_unshared(lp, &id, Some(at), volume, pitch);
                }
                MobEvent::LandingDust {
                    state,
                    at,
                    count,
                    speed,
                } => self.client_landing_dust(
                    lp,
                    state,
                    Vec3::new(at[0], at[1], at[2]),
                    count,
                    speed,
                ),
                MobEvent::PowderSnowParticle { at, velocity } => {
                    self.client.particles.0.add(
                        &ParticleOptions::simple(ParticleType::Snowflake),
                        at,
                        velocity,
                    );
                }
                MobEvent::LevelParticles {
                    kind,
                    at,
                    spread,
                    speed,
                    count,
                } => {
                    if let Some(ty) = ParticleType::from_name(kind) {
                        let options = ParticleOptions::simple(ty);
                        self.client
                            .particles
                            .0
                            .send_particles(&options, at, spread, speed, count, None);
                    }
                }
                MobEvent::Particles { kind, at, count } => {
                    if let Some(ty) = ParticleType::from_name(kind) {
                        let options = ParticleOptions::simple(ty);
                        if count == 0 {
                            self.client.particles.0.add(&options, at, [0.0; 3]);
                        }
                        for _ in 0..count {
                            let r = lp.common.lv.world.random.get_mut();
                            let p = [
                                at[0] + (f64::from(r.next_float()) - 0.5),
                                at[1] + (f64::from(r.next_float()) - 0.5) * 0.5,
                                at[2] + (f64::from(r.next_float()) - 0.5),
                            ];
                            let v = [
                                r.next_gaussian() * 0.02,
                                r.next_gaussian() * 0.02,
                                r.next_gaussian() * 0.02,
                            ];
                            self.client.particles.0.add(&options, p, v);
                        }
                    }
                }
                MobEvent::ParticleAt { kind, at, velocity } => {
                    if let Some(ty) = ParticleType::from_name(kind) {
                        let options = ParticleOptions::simple(ty);
                        self.client.particles.0.add(&options, at, velocity);
                    }
                }
                MobEvent::ParticleColored {
                    at,
                    color: [r, g, b],
                } => {
                    let options =
                        ParticleOptions::colored(ParticleType::EntityEffect, [r, g, b, 1.0]);
                    self.client.particles.0.add(&options, at, [0.0; 3]);
                }
                MobEvent::DigParticles { at } => self.warden_dig_particles(lp, at),
                MobEvent::LidPush {
                    shulker,
                    area,
                    delta,
                } => self.client_shulker_lid_push(lp, shulker, area, delta),
                _ => {}
            }
        }
    }
    /// `Snowball`/`ThrownEgg.handleEntityEvent(3)`: eight crumbs of the
    /// thrown item where it broke, at rest for a snowball, scattered by the
    /// client entity's random (the particle engine's here) for an egg.
    pub(in crate::game::client_side) fn item_burst(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        at: [f64; 3],
        item: &str,
    ) {
        let options = self.item_particle(lp, &sunrise_items::items::ItemStack::new(item, 1));
        let egg = item == "minecraft:egg";
        for _ in 0..8 {
            let v = if egg {
                let r = self.client.particles.0.random();
                [
                    (f64::from(r.next_float()) - 0.5) * 0.08,
                    (f64::from(r.next_float()) - 0.5) * 0.08,
                    (f64::from(r.next_float()) - 0.5) * 0.08,
                ]
            } else {
                [0.0; 3]
            };
            self.client.particles.0.add(&options, at, v);
        }
    }
    pub(in crate::game::client_side) fn pickup_arrow_geometry(
        &self,
        lp: &mut crate::game::ClientTurn,
        camera: glam::DVec3,
        alpha: f64,
        out: &mut Vec<Vertex>,
    ) {
        // ItemPickupParticle: a picked-up arrow flying to its collector, lit where it was taken.
        for p in &self.client.pickups.0.live {
            let super::pickups::Taken::Arrow(a) = &p.taken else {
                continue;
            };
            let start = out.len();
            self.mark_entity(start, a.entity_type());
            let outline = self.thing_outline(lp, p.wire, a.entity_type());
            let pose = &p.pose;
            let key = mod_api::EntityId::new(p.wire)
                .and_then(|wire| self.client.replicas.key_by_wire(wire));
            self.projectile_flames(
                lp,
                camera,
                alpha,
                (key, p.wire),
                a,
                (pose.pos, pose.old_pos, super::pickups::position(p, alpha)),
                out,
            );
            self.arrow_geometry(
                lp,
                camera,
                alpha,
                key,
                p.wire,
                pose.pos,
                pose.old_pos,
                pose.yaw,
                pose.old_yaw,
                pose.pitch,
                pose.old_pitch,
                a,
                super::pickups::position(p, alpha),
                out,
            );
            if let Some(rgb) = outline {
                self.mark_outline(&out[start..], rgb);
            }
        }
    }
    /// The light a projectile is drawn with, and its packed form, probed from `old_pos` to `pos`.
    fn projectile_light(
        lp: &crate::game::ClientTurn,
        a: &Projectile,
        pos: Vec3,
        old_pos: Vec3,
        at: [f64; 3],
        alpha: f64,
    ) -> (u8, u32) {
        // EntityRenderer.getPackedLightCoords: the block the light probe (the eye) is in.
        let probe_y = old_pos.y + (pos.y - old_pos.y) * alpha + a.kind.eye_height();
        let light = lp.common.lv.world.light(
            at[0].floor() as i32,
            probe_y.floor() as i32,
            at[2].floor() as i32,
        );
        let mut packed = (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8);
        // EntityRenderer.getBlockLightLevel: a shulker bullet and anything on fire are at 15 block light.
        if let Some(block) = a.block_light_override() {
            packed = (packed & 0xFF) | (u32::from(block) * 16) << 8;
        }
        (light, packed)
    }
    /// The projectile type's dimensions, or the size a mod answered for its replica.
    fn projectile_dimensions(&self, key: Option<EntityKey>, a: &Projectile) -> [f32; 3] {
        key.and_then(|key| self.client.replicas.live_pose(key))
            .and_then(|p| p.size_answer)
            .filter(|s| s.vanilla == a.kind.dimensions())
            .and_then(|s| s.size)
            .unwrap_or_else(|| a.kind.dimensions())
    }
    /// A projectile replica's observation: the fire timer its body keeps and the renderer offset of this frame.
    fn projectile_visual(
        &self,
        key: EntityKey,
        wire: u32,
        a: &Projectile,
        alpha: f64,
    ) -> Option<(EntityTypeKey, VisualState)> {
        let base = self.client.replica_store.base(key)?;
        let old = self.client.replicas.old_living(key)?;
        let state = VisualState {
            fire_ticks: a.arrow.as_ref().map_or(a.fire_ticks, |s| s.fire_ticks),
            render_offset: self.renderer_offset(key, alpha),
            ..VisualState::object(base, old, self.tracked_entity_on_fire(wire))
        };
        Some((base.kind, state))
    }
    /// `displayFireAnimation` (see `replica_effects.rs`) of a projectile, submitted once before any renderer-specific drawing; a pickup arrow whose replica left reads its own fire at `at`.
    fn projectile_flames(
        &self,
        lp: &crate::game::ClientTurn,
        camera: glam::DVec3,
        alpha: f64,
        (key, wire): (Option<EntityKey>, u32),
        a: &Projectile,
        (pos, old_pos, at): (Vec3, Vec3, [f64; 3]),
        out: &mut Vec<Vertex>,
    ) {
        let flame = match key.and_then(|key| self.projectile_visual(key, wire, a, alpha)) {
            Some((kind, state)) => {
                display_fire_animation(kind, &state).then(|| state.flame_at(alpha))
            }
            None => a.on_fire().then(|| Vec3::new(at[0], at[1], at[2])),
        };
        let Some(flame) = flame else {
            return;
        };
        let [width, height, _] = self.projectile_dimensions(key, a);
        let (light, _) = Self::projectile_light(lp, a, pos, old_pos, at, alpha);
        let c = (glam::DVec3::new(flame.x, flame.y, flame.z) - camera).as_vec3();
        flame_geometry(
            &self.client.gui.atlas,
            c,
            width,
            height,
            lp.common.pl.yaw,
            light,
            out,
        );
    }
    /// ArrowRenderer for one arrow drawn at `at`, its light probed at `pos`, turned from its old and current rotation.
    fn arrow_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        camera: glam::DVec3,
        alpha: f64,
        key: Option<EntityKey>,
        wire: u32,
        pos: Vec3,
        old_pos: Vec3,
        base_yaw: f32,
        old_yaw: f32,
        base_pitch: f32,
        old_pitch: f32,
        a: &Projectile,
        at: [f64; 3],
        out: &mut Vec<Vertex>,
    ) {
        let atlas = &self.client.gui.atlas;
        let p = glam::DVec3::from_array(at) - camera;
        let c = p.as_vec3();
        let (_, packed) = Self::projectile_light(lp, a, pos, old_pos, at, alpha);
        self.run_stock_render_state_modifiers(lp, a.entity_type(), wire, || {
            let partial = alpha as f32;
            let [width, height, eye_height] = self.projectile_dimensions(key, a);
            crate::game::client_side::native_render_state_modifiers::basic_entity_render_state(
                wire,
                partial,
                a.age as f32 + partial,
                old_yaw + partial * (base_yaw - old_yaw),
                old_pitch + partial * (base_pitch - old_pitch),
                at,
                [width, height],
                eye_height,
                camera,
            )
        });
        let Some(model) = self.client.arrow_model.as_ref() else {
            return;
        };
        let Some(r) = resolve_arrow_sprite(atlas, a.arrow_texture()) else {
            return;
        };
        // ArrowRenderer: `Mth.lerp(partialTick, state.yRotO, state.yRot)`, and the same for the pitch.
        let alpha32 = alpha as f32;
        let yaw = old_yaw + alpha32 * (base_yaw - old_yaw);
        let pitch = old_pitch + alpha32 * (base_pitch - old_pitch);
        let m = glam::Mat4::from_translation(c)
            * glam::Mat4::from_rotation_y((yaw - 90.0) * DEG_TO_RAD)
            * glam::Mat4::from_rotation_z(pitch * DEG_TO_RAD);
        // ArrowRenderer: `state.shake = shakeTime - partialTicks`; ArrowModel.setupAnim rolls the root.
        let shake = a
            .arrow
            .as_ref()
            .map_or(0.0, |s| s.shake as f32 - alpha as f32);
        let roll = if shake > 0.0 {
            -(shake * 3.0).msin() * shake * (std::f32::consts::PI / 180.0)
        } else {
            0.0
        };
        let pose_for = |part: &sunrise_client::mobs::Part| {
            let mut pose = part.pose;
            if std::ptr::eq(part, model) {
                pose[5] += roll;
            }
            pose
        };
        sunrise_client::mobs::render_model(
            model,
            m,
            &pose_for,
            [r.u0, r.v0, r.u1, r.v1],
            packed,
            0,
            out,
        );
    }
    pub(in crate::game) fn projectile_geometry<'a>(
        &self,
        lp: &crate::game::ClientTurn,
        camera: glam::DVec3,
        alpha: f64,
        projectiles: impl Iterator<Item = (EntityKey, &'a Projectile, [f64; 3])>,
        out: &mut Vec<Vertex>,
    ) {
        let atlas = &self.client.gui.atlas;
        let (right, up) = thrown_item_axes(
            self.client.camera_type,
            lp.common.pl.yaw,
            lp.common.pl.pitch,
        );
        // A glowing projectile's outline: what it drew up to the next one.
        let mut glowing = None;
        for (key, a, at) in projectiles {
            if let Some((start, mark, rgb)) = glowing.take() {
                self.mark_entity_outline(out, start, mark, rgb);
            }
            let (Some(wire), Some(base), Some(old)) = (
                self.client.replicas.wire_of_key(key).map(|id| id.get()),
                self.client.replica_store.base(key),
                self.client.replicas.old_living(key),
            ) else {
                continue;
            };
            self.mark_entity(out.len(), a.entity_type());
            if let Some(rgb) = self.thing_outline(lp, wire, a.entity_type()) {
                let mark = crate::game::native_block_entity_draw::nested_draws_mark();
                glowing = Some((out.len(), mark, rgb));
            }
            self.projectile_flames(
                lp,
                camera,
                alpha,
                (Some(key), wire),
                a,
                (base.position(), old.pos, at),
                out,
            );
            if a.is_arrow() {
                self.arrow_geometry(
                    lp,
                    camera,
                    alpha,
                    Some(key),
                    wire,
                    base.position(),
                    old.pos,
                    base.yaw,
                    old.yaw,
                    base.pitch,
                    old.pitch,
                    a,
                    at,
                    out,
                );
                continue;
            }
            let p = glam::DVec3::from_array(at) - camera;
            let c = p.as_vec3();
            let (_, packed) = Self::projectile_light(lp, a, base.position(), old.pos, at, alpha);
            // WindChargeRenderer.
            if matches!(
                a.kind,
                ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge
            ) {
                self.wind_charge_geometry(a, c, packed, alpha as f32, out);
                continue;
            }
            // ShulkerBulletRenderer: the tumbling bullet model, then a larger
            // translucent copy of it (colour 0x26FFFFFF); always 15 block light.
            if matches!(a.kind, ProjectileKind::ShulkerBullet { .. }) {
                let model = &self.client.entity_models.shulker_bullet;
                if let (Some(model), Some(r)) =
                    (model, atlas.sprites.get("entity/shulker/spark").copied())
                {
                    let tc = a.age as f32 + alpha as f32;
                    let mut poses = sunrise_sim::mobs::anim::Poses::new(model);
                    poses.yrot("main", base.yaw * DEG_TO_RAD);
                    poses.xrot("main", base.pitch * DEG_TO_RAD);
                    let light = (packed & 0xFF) | ((15 * 16) << 8);
                    let base = glam::Mat4::from_translation(c)
                        * glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.15, 0.0))
                        * glam::Mat4::from_rotation_y(
                            trig::sin(f64::from(tc * 0.1)) * 180.0 * DEG_TO_RAD,
                        )
                        * glam::Mat4::from_rotation_x(
                            trig::cos(f64::from(tc * 0.1)) * 180.0 * DEG_TO_RAD,
                        )
                        * glam::Mat4::from_rotation_z(
                            trig::sin(f64::from(tc * 0.15)) * 360.0 * DEG_TO_RAD,
                        )
                        * glam::Mat4::from_scale(glam::Vec3::new(-0.5, -0.5, 0.5));
                    let uv = [r.u0, r.v0, r.u1, r.v1];
                    sunrise_client::mobs::render::draw(
                        model,
                        base,
                        &poses,
                        uv,
                        0xFFFF_FFFF,
                        light,
                        0,
                        out,
                    );
                    // The translucent shell blends over the opaque core
                    // (`RenderTypes.entityTranslucent`).
                    let shell = out.len();
                    sunrise_client::mobs::render::draw(
                        model,
                        base * glam::Mat4::from_scale(glam::Vec3::splat(1.5)),
                        &poses,
                        uv,
                        0x26FF_FFFF,
                        light,
                        0,
                        out,
                    );
                    sunrise_client::gfx::mark_oit(&mut out[shell..]);
                }
                continue;
            }
            // WitherSkullRenderer: the skull model facing its flight.
            if let Some(dangerous) = skull_kind(a) {
                let model = &self.client.entity_models.wither_skull;
                let tex = if dangerous {
                    "entity/wither/wither_invulnerable"
                } else {
                    "entity/wither/wither"
                };
                if let (Some(model), Some(r)) = (model, atlas.sprites.get(tex).copied()) {
                    let mut poses = sunrise_sim::mobs::anim::Poses::new(model);
                    poses.yrot("head", base.yaw * DEG_TO_RAD);
                    poses.xrot("head", base.pitch * DEG_TO_RAD);
                    let base = glam::Mat4::from_translation(c)
                        * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0));
                    sunrise_client::mobs::render::draw(
                        model,
                        base,
                        &poses,
                        [r.u0, r.v0, r.u1, r.v1],
                        0xFFFF_FFFF,
                        packed,
                        0,
                        out,
                    );
                }
                continue;
            }
            if self.thrown_item_geometry(lp, key, a, alpha, at, camera, c, packed, out) {
                continue;
            }
            // `ThrownItemRenderer` for a fireball: the item `Fireball.getItem`
            // returns (a fire charge until `setItem` gave it another), its model
            // at the renderer's scale for the kind. `packed` is already 15, the
            // renderer's full bright.
            if let Some(stack) = a.item.as_ref() {
                let mut owner = super::item_draw::owner_at(at, 0.0, a.entity_type());
                owner.entity_id = Some(wire);
                let state = self.resolve_item(lp, stack, DisplayContext::Ground, Some(&owner), 0);
                let pose = glam::Mat4::from_translation(c)
                    * glam::Mat4::from_quat(self.camera_orientation(lp))
                    * glam::Mat4::from_scale(glam::Vec3::splat(a.sprite_scale()));
                self.submit_item_world(lp, &state, pose, packed, out);
                continue;
            }
            let Some(name) = a.item_sprite() else {
                continue;
            };
            let Some(r) = atlas.sprites.get(name).copied() else {
                continue;
            };
            let lift = is_item_billboard(&a.kind);
            let quad = thrown_item_quad(c, right, up, a.sprite_scale(), lift);
            for (v, uv) in quad
                .iter()
                .zip([[r.u0, r.v1], [r.u1, r.v1], [r.u1, r.v0], [r.u0, r.v0]])
            {
                out.push(Vertex {
                    normal: [0; 4],
                    pos: v.to_array(),
                    uv,
                    layer: 0,
                    color: 0xFFFF_FFFF,
                    light: packed,

                    glint_uv: [0.0, 0.0],
                });
            }
        }
        if let Some((start, mark, rgb)) = glowing {
            self.mark_entity_outline(out, start, mark, rgb);
        }
    }
    /// Whether this frame's models can be posed on the GPU (`begin_skinning`).
    pub(in crate::game::client_side) fn skinning(&self) -> bool {
        self.client
            .renderer
            .0
            .as_ref()
            .is_some_and(|r| r.skins_entities() && r.skinned_models().is_some())
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn mob_geometry(
        &self,
        lp: &mut crate::game::ClientTurn,
        camera: glam::DVec3,
        alpha: f64,
        out: &mut Vec<Vertex>,
    ) {
        let frame = self.begin_mob_geometry(lp, camera, alpha);
        let run: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .map(|(key, _)| key)
            .collect();
        self.mob_run_geometry(lp, &frame, &run, out);
        self.mark_motion(out.len(), 0);
        self.other_creature_geometry(lp, camera, alpha, out);
    }
    pub(in crate::game) fn other_creature_geometry(
        &self,
        lp: &mut crate::game::ClientTurn,
        camera: glam::DVec3,
        alpha: f64,
        out: &mut Vec<Vertex>,
    ) {
        self.elder_apparition_geometry(lp, alpha, out);
        self.spawner_geometry(lp, camera, alpha, out);
        let live = lp
            .common
            .lv
            .bodies
            .projectiles
            .iter()
            .filter_map(|(key, a)| {
                let wire = self.client.replicas.wire_of_key(key)?.get();
                if self.hides_as_camera(lp, wire) {
                    return None;
                }
                let base = self.client.replica_store.base(key)?;
                let old = self.client.replicas.old_living(key)?.pos;
                let p = base.position();
                let at = [
                    old.x + (p.x - old.x) * alpha,
                    old.y + (p.y - old.y) * alpha,
                    old.z + (p.z - old.z) * alpha,
                ];
                Some((key, a, at))
            });
        self.projectile_geometry(lp, camera, alpha, live, out);
    }
}

#[cfg(test)]
mod arrow_sprite_tests {
    use super::resolve_arrow_sprite;
    use sunrise_client::hud::{HudAtlas, MISSING_SPRITE, Rect};
    use sunrise_sim::projectiles::ArrowTexture;

    fn rect(u0: f32) -> Rect {
        Rect {
            u0,
            v0: 0.0,
            u1: u0 + 0.1,
            v1: 0.1,
            w: 16,
            h: 16,
        }
    }

    #[test]
    fn custom_arrow_uses_sprite_or_missing_and_stock_skips_when_absent() {
        let mut atlas = HudAtlas::boot();
        let missing = rect(0.1);
        let custom = rect(0.4);
        atlas.sprites.insert(MISSING_SPRITE.into(), missing);

        assert_eq!(
            resolve_arrow_sprite(&atlas, ArrowTexture::Custom("ruby:entity/projectiles/dart")),
            Some(missing)
        );
        assert_eq!(
            resolve_arrow_sprite(&atlas, ArrowTexture::Stock("entity/projectiles/arrow")),
            None
        );

        atlas
            .sprites
            .insert("ruby:entity/projectiles/dart".into(), custom);
        assert_eq!(
            resolve_arrow_sprite(&atlas, ArrowTexture::Custom("ruby:entity/projectiles/dart")),
            Some(custom)
        );
    }
}
