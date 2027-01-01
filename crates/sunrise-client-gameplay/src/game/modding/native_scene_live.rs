//! Living screen scenes (`DrawContext::draw_scene` with entities, particles or a clock):
//! a scene's blocks as `native_scene` draws them, with entities standing in them and
//! particles that live in them, as GuideME's guide scenes and Ponder show. The game keeps,
//! per calling mod and clock id, a small level of each scene's blocks (for the blocks'
//! animate ticks and the particles' collisions), its own particle engine and its entities,
//! prepared for drawing only as `DrawContext::entity` prepares them. Nothing of it reaches
//! the client's level, its particle engine or its sounds. A scene of blocks alone never
//! comes here.
use super::native_scene::{
    ProjectedAnnotations, SceneBlock, SceneQuad, face_shade, project_annotations, scene_matrix,
    shaded, valid_view,
};
use crate::game::client_side::replicas::OwnedPose;
use glam::{DVec3, Quat, Vec3};
use mod_api::{
    GuiEntity, GuiEntityError, SCENE_ANIMATE_PICKS, SCENE_CATCH_UP, SCENE_MAX_ANIMATING,
    SCENE_MAX_BOXES, SCENE_MAX_ENTITIES, SCENE_MAX_LINES, SCENE_MAX_PARTICLES, Scene, SceneClock,
    SceneError, SceneView,
};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};
use sunrise_client::{
    animate_tick::{AnimateContext, animate_scene},
    hud::HudBatch,
    mesher::Vertex,
    particles::{ParticleEngine, ParticleLevel},
};
use sunrise_core::geometry::Vec3 as Position;
use sunrise_gameplay_common::game::api_values::TryIntoEngine as _;
use sunrise_level::particle_options::ParticleOptions;
use sunrise_level::{chunk::Chunk, world::World};
use sunrise_sim::mobs::{Mob, MobSyncedWork, OldLiving};
use sunrise_sim::store::base::EntityBase;

/// How many scenes the game keeps: a guide page rarely shows more. The one drawn
/// longest ago goes first.
const KEPT: usize = 16;
/// An entity or particle this far out is refused, as a level's border would refuse it;
/// a block this far out draws but has no animate tick.
const FAR: f64 = 30_000_000.0;

/// One scene's kept state.
struct Live {
    /// The mod that drew it, and its clock's id.
    owner: &'static str,
    id: u32,
    /// The hash of the blocks it was made for.
    key: u64,
    /// The entities it was made for.
    entities: Vec<GuiEntity>,
    /// The last tick it ran.
    tick: u64,
    /// The frame it last drew in.
    frame: u64,
    world: World,
    /// The scene's blocks its small level holds: what the animate ticks pick among.
    picks: Vec<[i32; 3]>,
    engine: ParticleEngine,
    /// One per scene entity, in order.
    mobs: Vec<(EntityBase, Mob, MobSyncedWork)>,
    /// The render pose of each scene entity, in the same order, set each frame.
    poses: Vec<OwnedPose>,
    /// The scene's own previous-tick pose of each scene entity, in the same order, set each frame.
    olds: Vec<OldLiving>,
    /// Geometry scratch, kept so a frame allocates none.
    verts: Vec<Vertex>,
}

/// The living scenes the game's drawing keeps, and the frame's animating budget.
#[derive(Default)]
pub struct LiveScenes {
    live: Vec<Live>,
    /// The frame `animating` counts.
    frame: u64,
    /// The scenes (mod, id) that animated in `frame`.
    animating: Vec<(&'static str, u32)>,
}

impl LiveScenes {
    /// Forgets every kept scene: their particles name the old atlas's sprites and their
    /// entities the old resources' types (a resource reload), or the world closed.
    pub fn clear(&mut self) {
        self.live.clear();
        self.animating.clear();
    }
    /// How many scenes are kept.
    #[cfg(any(test, feature = "test-support"))]
    pub fn len(&self) -> usize {
        self.live.len()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn is_empty(&self) -> bool {
        self.live.is_empty()
    }
    /// Whether scene (`owner`, `id`) may animate in `frame`: the first
    /// `SCENE_MAX_ANIMATING` scenes a frame do, each as often as it is drawn.
    pub fn admit(&mut self, frame: u64, owner: &'static str, id: u32) -> bool {
        if self.frame != frame {
            self.frame = frame;
            self.animating.clear();
        }
        if self.animating.contains(&(owner, id)) {
            return true;
        }
        if self.animating.len() >= SCENE_MAX_ANIMATING {
            return false;
        }
        self.animating.push((owner, id));
        true
    }
}

/// The blocks' hash: a scene whose blocks change starts over.
pub fn scene_key(blocks: &[SceneBlock<'_>]) -> u64 {
    let mut h = DefaultHasher::new();
    for b in blocks {
        (b.pos, b.state.0).hash(&mut h);
    }
    h.finish()
}

/// The seed of scene `id`'s tick `tick`: the same ticks give the same particles.
pub(in crate::game::client_side) fn tick_seed(id: u32, tick: u64) -> i64 {
    let mut h = DefaultHasher::new();
    (0x5343_454e_u32, id, tick).hash(&mut h);
    h.finish() as i64
}

/// The ticks a scene last run at `last` runs to show `tick`: whether it starts over from
/// no particles first (a jump past `SCENE_CATCH_UP`), and the first and last tick to run.
/// None when nothing runs (paused, or a tick behind, which the caller starts over).
pub fn ticks_to_run(last: u64, tick: u64) -> Option<(bool, u64, u64)> {
    if tick <= last {
        return None;
    }
    let restart = tick - last > SCENE_CATCH_UP;
    let first = if restart {
        tick - SCENE_CATCH_UP + 1
    } else {
        last + 1
    };
    Some((restart, first, tick))
}

/// The camera turn that shows a particle's quad flat to the screen through
/// `scene_matrix`: its up up the screen and its right to the right.
pub fn facing_viewer(view: SceneView) -> Quat {
    Quat::from_rotation_y(-view.yaw.to_radians()) // java-math: mod scene camera, not vanilla
        * Quat::from_rotation_x(view.pitch.to_radians()) // java-math: mod scene camera, not vanilla
        * Quat::from_rotation_y(std::f32::consts::PI)
}

/// Whether `scene` lives (entities, particles, or animating blocks); lines and boxes alone keep no state.
pub fn lives(scene: &Scene) -> bool {
    !scene.entities.is_empty()
        || !scene.particles.is_empty()
        || scene.clock.is_some_and(|c| c.animate_blocks)
}

/// Validate a scene's line and box caps, finite coordinates, finite positive widths (including filled boxes), and `min <= max` per axis.
pub fn check_primitives(scene: &Scene) -> Result<(), SceneError> {
    if scene.lines.len() > SCENE_MAX_LINES {
        return Err(SceneError::TooManyLines);
    }
    if scene.boxes.len() > SCENE_MAX_BOXES {
        return Err(SceneError::TooManyBoxes);
    }
    let finite = |v: &[f32; 3]| v.iter().all(|c| c.is_finite());
    for (index, line) in (0u32..).zip(&scene.lines) {
        if !finite(&line.from) || !finite(&line.to) || !line.width.is_finite() || line.width <= 0.0
        {
            return Err(SceneError::BadLine { index });
        }
    }
    for (index, b) in (0u32..).zip(&scene.boxes) {
        if !finite(&b.min)
            || !finite(&b.max)
            || !b.width.is_finite()
            || b.width <= 0.0
            || (0..3).any(|i| b.min[i] > b.max[i])
        {
            return Err(SceneError::BadBox { index });
        }
    }
    Ok(())
}

/// Validate a living scene's view, entity/particle caps, clock, and placements before borrowing or mutating live scene state.
pub fn check(rect: [f32; 4], scene: &Scene, view: SceneView) -> Result<SceneClock, SceneError> {
    if !valid_view(rect, view) {
        return Err(SceneError::BadView);
    }
    if scene.entities.len() > SCENE_MAX_ENTITIES {
        return Err(SceneError::TooManyEntities);
    }
    if scene.particles.len() > SCENE_MAX_PARTICLES {
        return Err(SceneError::TooManyParticles);
    }
    let clock = scene.clock.ok_or(SceneError::NoClock)?;
    if !clock.partial.is_finite() {
        return Err(SceneError::BadClock);
    }
    let placed = |p: &[f64; 3]| p.iter().all(|v| v.is_finite() && v.abs() <= FAR);
    for (index, e) in (0u32..).zip(&scene.entities) {
        if !placed(&e.pos)
            || ![e.yaw, e.head_yaw, e.head_pitch]
                .iter()
                .all(|v| v.is_finite())
        {
            return Err(SceneError::BadEntity { index });
        }
    }
    for (index, p) in (0u32..).zip(&scene.particles) {
        if !placed(&p.pos) || !p.velocity.iter().all(|v| v.is_finite()) {
            return Err(SceneError::BadParticle { index });
        }
    }
    Ok(clock)
}

/// `DrawContext::entity`'s refusal for scene entity `index`, by the same name.
fn entity_refusal(error: GuiEntityError, index: u32) -> SceneError {
    match error {
        GuiEntityError::BadData => SceneError::BadData { index },
        GuiEntityError::NoEntity => SceneError::NoEntity { index },
        GuiEntityError::Unavailable | GuiEntityError::BadView => SceneError::Unavailable,
        _ => SceneError::UnknownType { index },
    }
}

impl crate::game::ClientGame<'_> {
    /// Draw a screen scene (`DrawContext::draw_scene`), validating view, primitives, and annotation projection before touching live state or budget.
    pub fn native_draw_scene(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
        rect: [f32; 4],
        blocks: &[SceneBlock<'_>],
        scene: &Scene,
        view: SceneView,
    ) -> Result<(), SceneError> {
        if !self.common.native_window() {
            return Err(SceneError::Unavailable);
        }
        // Validate view, primitives, and annotation projection before branching or touching live state/budget.
        if !valid_view(rect, view) {
            return Err(SceneError::BadView);
        }
        check_primitives(scene)?;
        let annotations = if scene.lines.is_empty() && scene.boxes.is_empty() {
            ProjectedAnnotations::default()
        } else {
            let m = scene_matrix(rect, view);
            let white = [self.client.gui.atlas.white_uv(); 4];
            project_annotations(&scene.lines, &scene.boxes, m, white).ok_or(SceneError::BadView)?
        };
        if !lives(scene) {
            let scene_clock = scene.clock.filter(|c| c.partial.is_finite()).map(|c| {
                let tick = c.tick as i64;
                (tick, c.partial, c.tick as f64 + f64::from(c.partial))
            });
            return self.draw_scene_quads(
                lp,
                batch,
                rect,
                blocks,
                annotations,
                view,
                scene_clock,
                |_, _| {},
            );
        }
        let clock = check(rect, scene, view)?;
        // Checked whole before anything is kept; an empty list allocates nothing.
        let added = scene
            .particles
            .iter()
            .zip(0u32..)
            .map(|(p, index)| {
                p.options
                    .try_into_engine(&())
                    .map(|o| (o, p.pos, p.velocity))
                    .map_err(|_| SceneError::BadParticle { index })
            })
            .collect::<Result<Vec<(ParticleOptions, _, _)>, _>>()?;
        // The client's entities as they are this frame, refused before anything is kept.
        let mut existing = Vec::new();
        for (index, e) in (0u32..).zip(&scene.entities) {
            if let GuiEntity::Existing(_) = e.entity {
                let prepared = self
                    .prepare_gui_entity(lp, &e.entity)
                    .map_err(|error| entity_refusal(error, index))?;
                existing.push((index as usize, prepared));
            }
        }
        let owner = mod_api::content::crash::current_native_mod().unwrap_or("");
        let mut scenes = self
            .client
            .live_scenes
            .0
            .try_borrow_mut()
            .map_err(|_| SceneError::Unavailable)?;
        let key = scene_key(blocks);
        let at = scenes
            .live
            .iter()
            .position(|l| l.owner == owner && l.id == clock.id);
        let same = |l: &Live| {
            l.key == key
                && l.entities.len() == scene.entities.len()
                && l.entities
                    .iter()
                    .zip(&scene.entities)
                    .all(|(a, b)| *a == b.entity)
        };
        let frame = self.client.frames;
        if !scenes.admit(frame, owner, clock.id) {
            // Past the budget: the blocks, and the scene's last state when it is this one's.
            let last = at.filter(|&i| same(&scenes.live[i]));
            match last {
                Some(i) => {
                    let l = &mut scenes.live[i];
                    l.frame = frame;
                    self.draw_live(lp, batch, rect, blocks, annotations, view, l, clock.partial)?;
                }
                None => {
                    let tick = clock.tick as i64;
                    let scene_clock = (
                        tick,
                        clock.partial,
                        clock.tick as f64 + f64::from(clock.partial),
                    );
                    self.draw_scene_quads(
                        lp,
                        batch,
                        rect,
                        blocks,
                        annotations,
                        view,
                        Some(scene_clock),
                        |_, _| {},
                    )?
                }
            }
            return Err(SceneError::TooManyScenes);
        }
        let fresh = at.is_none_or(|i| !same(&scenes.live[i]) || clock.tick < scenes.live[i].tick);
        let i = if fresh {
            let made = self.live_scene(lp, blocks, scene, owner, clock, key, existing)?;
            match at {
                Some(i) => {
                    scenes.live[i] = made;
                    i
                }
                None => {
                    if scenes.live.len() == KEPT
                        && let Some(oldest) = (0..KEPT).min_by_key(|&i| scenes.live[i].frame)
                    {
                        scenes.live.swap_remove(oldest);
                    }
                    scenes.live.push(made);
                    scenes.live.len() - 1
                }
            }
        } else {
            let slot = at.unwrap_or_default();
            let l = &mut scenes.live[slot];
            for (index, mob) in existing {
                l.mobs[index] = mob;
            }
            slot
        };
        let l = &mut scenes.live[i];
        l.frame = frame;
        self.advance_live_scene(l, clock, &added);
        {
            let Live {
                mobs, poses, olds, ..
            } = &mut *l;
            poses.clear();
            olds.clear();
            for (index, ((base, mob, _), e)) in (0u32..).zip(mobs.iter_mut().zip(&scene.entities)) {
                let (at, old) =
                    pose(base, mob, e, clock).ok_or(SceneError::UnknownType { index })?;
                poses.push(at);
                olds.push(old);
            }
        }
        self.draw_live(lp, batch, rect, blocks, annotations, view, l, clock.partial)
    }

    /// Draw `l`'s blocks, entities, particles, and pre-projected `annotations` at `partial` into the next tick.
    fn draw_live(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
        rect: [f32; 4],
        blocks: &[SceneBlock<'_>],
        annotations: ProjectedAnnotations,
        view: SceneView,
        l: &mut Live,
        partial: f32,
    ) -> Result<(), SceneError> {
        let Live {
            tick,
            engine,
            entities,
            mobs,
            poses,
            olds,
            verts,
            ..
        } = l;
        let scene_clock = (*tick as i64, partial, *tick as f64 + f64::from(partial));
        self.draw_scene_quads(
            lp,
            batch,
            rect,
            blocks,
            annotations,
            view,
            Some(scene_clock),
            |quads, render_view| {
                for ((((base, mob, synced), pose), old), entity) in mobs
                    .iter()
                    .zip(poses.iter())
                    .zip(olds.iter())
                    .zip(entities.iter())
                {
                    verts.clear();
                    // `DrawContext::entity`'s submission, in the scene's coordinates.
                    self.gui_entity_geometry_at(
                        lp,
                        mob,
                        base,
                        *old,
                        synced.read(),
                        scene_wire(entity),
                        pose,
                        partial,
                        DVec3::ZERO,
                        Some(render_view),
                        verts,
                    );
                    entity_quads(verts, quads);
                }
                verts.clear();
                let base = facing_viewer(view);
                engine.render(DVec3::ZERO, base, partial, &|_| 0xFF, verts);
                for q in verts.as_chunks::<4>().0 {
                    quads.push(SceneQuad {
                        corners: q.each_ref().map(|v| Vec3::from_array(v.pos)),
                        uv: q.each_ref().map(|v| v.uv),
                        color: q[0].color,
                        normal: Vec3::Z,
                        cull: false,
                        translucent: (q[0].color >> 24) < 0xFF,
                    });
                }
            },
        )
    }

    /// A new kept scene: a level of `blocks`, an empty particle engine on the GUI atlas
    /// held to `SCENE_MAX_PARTICLES`, and `scene`'s entities prepared once — reusing the
    /// already-prepared `Existing` actors from `existing` in their original slots and
    /// preparing the remaining entries as `DrawContext::entity` prepares them (made for
    /// drawing only, nothing joins a level).
    fn live_scene(
        &self,
        lp: &crate::game::ClientTurn,
        blocks: &[SceneBlock<'_>],
        scene: &Scene,
        owner: &'static str,
        clock: SceneClock,
        key: u64,
        existing: Vec<(usize, (EntityBase, Mob, MobSyncedWork))>,
    ) -> Result<Live, SceneError> {
        let mut prepared_existing = existing.into_iter().peekable();
        let mut mobs = Vec::with_capacity(scene.entities.len());
        for (index, e) in (0u32..).zip(&scene.entities) {
            let prepared = if let Some((_, prepared)) =
                prepared_existing.next_if(|&(slot, _)| slot == index as usize)
            {
                prepared
            } else {
                self.prepare_gui_entity(lp, &e.entity)
                    .map_err(|error| entity_refusal(error, index))?
            };
            mobs.push(prepared);
        }
        let mut world = World::new(self.common.res.facts().air, 0);
        let mut picks = Vec::new();
        let near = |v: i32| f64::from(v).abs() <= FAR;
        for b in blocks {
            if !(near(b.pos[0]) && near(b.pos[2])) {
                continue;
            }
            let at = (b.pos[0] >> 4, b.pos[2] >> 4);
            if world.chunks.get(&at).is_none() {
                world.chunks.insert(at, Arc::new(Chunk::empty(at.0, at.1)));
            }
            // Outside the level's height a block draws but has no animate tick.
            if world.set_stored(b.pos[0], b.pos[1], b.pos[2], b.state) {
                picks.push(b.pos);
            }
        }
        let mut engine = ParticleEngine::new(
            &self.common.pack.source,
            &self.client.gui.atlas.sprites,
            &self.client.gui.atlas.translucent,
        );
        engine.set_block_state_source(crate::game::particle_block_states);
        engine.live_limit = Some(SCENE_MAX_PARTICLES);
        // The spawn limiter's camera at the blocks' middle: the view never changes what lives.
        if !picks.is_empty() {
            let n = picks.len() as f64;
            let sum = picks.iter().fold([0.0; 3], |s, p| {
                [
                    s[0] + f64::from(p[0]),
                    s[1] + f64::from(p[1]),
                    s[2] + f64::from(p[2]),
                ]
            });
            engine.camera = sum.map(|v| v / n + 0.5);
        }
        Ok(Live {
            owner,
            id: clock.id,
            key,
            entities: scene.entities.iter().map(|e| e.entity.clone()).collect(),
            tick: clock.tick,
            frame: self.client.frames,
            world,
            picks,
            engine,
            mobs,
            poses: Vec::new(),
            olds: Vec::new(),
            verts: Vec::new(),
        })
    }

    /// Runs `l`'s ticks up to `clock.tick` as the client's tick runs them: the blocks'
    /// animate ticks (`SCENE_ANIMATE_PICKS` picks among the scene's own blocks), then the
    /// particles (`ParticleEngine.tick`). A jump past `SCENE_CATCH_UP` starts over from no
    /// particles and runs only the last `SCENE_CATCH_UP` ticks. The first tick run also
    /// adds `added`. Particles' sounds are dropped.
    fn advance_live_scene(
        &self,
        l: &mut Live,
        clock: SceneClock,
        added: &[(ParticleOptions, [f64; 3], [f64; 3])],
    ) {
        let Some((restart, first, last)) = ticks_to_run(l.tick, clock.tick) else {
            return;
        };
        let Live {
            world,
            engine,
            picks,
            ..
        } = l;
        if restart {
            engine.clear();
        }
        engine.particle_level = self.client.settings.particles;
        let facts = self.common.res.facts();
        let tables = &self.client.client_pack.context.mesh.tables;
        let model_offset = |state, x, z| tables.offset(state, x, z);
        let ctx = AnimateContext {
            enchant_power: &self.client.ambience.enchant_power,
            world,
            facts,
            collision: self.common.collision,
            biomes: world_biomes!(self),
            registry: self.common.pack.assets.registry,
            raining_at: &|_| false,
            height_no_leaves: &|_| i32::MIN,
            firefly_bush_sounds: false,
            creaking_active: false,
            sky_darken: 0,
            marker: None,
            ambient_particles: None,
            model_offset: &model_offset,
            gateway_particles: &|_, _| 0,
            thundering: false,
            ultrawarm: false,
            game_time: self.level_data.game_time,
            block_parts: None,
        };
        let level = ParticleLevel::new(world, facts, self.common.collision);
        for tick in first..=last {
            let seed = tick_seed(clock.id, tick);
            engine.seed_randoms(seed, seed.rotate_left(21), seed.rotate_left(42));
            engine.seed_particle_randoms(seed.rotate_left(53));
            if tick == first {
                for (options, at, velocity) in added {
                    engine.add_with(Some(&level), options, *at, *velocity, false, false);
                }
            }
            if clock.animate_blocks {
                animate_scene(
                    self.client_res().animate(),
                    engine,
                    &ctx,
                    picks,
                    SCENE_ANIMATE_PICKS,
                );
            }
            engine.tick(&level);
            engine.sounds.clear();
        }
        l.tick = clock.tick;
    }
}

/// `mob` placed and turned as `e` says, at the clock's tick (its age, which idle animations read): no tick moves it. Returns its render and old pose, None for an unknown type.
fn pose(
    base: &mut EntityBase,
    mob: &mut Mob,
    e: &mod_api::SceneEntity,
    clock: SceneClock,
) -> Option<(OwnedPose, OldLiving)> {
    let kind = mod_api::__private::resolved_entity_type_key(&mob.kind.id)?;
    let [x, y, z] = e.pos;
    let at = Position::new(x, y, z);
    base.yaw = e.yaw;
    mob.body_yaw = e.yaw;
    mob.head_yaw = e.head_yaw;
    base.pitch = e.head_pitch;
    base.tick_count = clock.tick as u32;
    let old = OldLiving {
        pos: at,
        yaw: e.yaw,
        pitch: e.head_pitch,
        head_yaw: e.head_yaw,
        body_yaw: e.yaw,
    };
    let pose = OwnedPose {
        pos: at,
        old_pos: at,
        yaw: e.yaw,
        old_yaw: e.yaw,
        pitch: e.head_pitch,
        old_pitch: e.head_pitch,
        head_yaw: e.head_yaw,
        old_head_yaw: e.head_yaw,
        eye_height: mob.eye_height() as f32,
        kind,
    };
    Some((pose, old))
}

/// The wire id a scene entity draws with: its handle's for a client's entity, `u32::MAX` for one made for drawing.
fn scene_wire(entity: &GuiEntity) -> u32 {
    match entity {
        GuiEntity::Existing(handle) => handle.id().get(),
        _ => u32::MAX,
    }
}

/// An entity's quads as scene quads: shaded by face as the scene's blocks are, the
/// faces looking away dropped.
fn entity_quads(verts: &[Vertex], quads: &mut Vec<SceneQuad>) {
    for q in verts.as_chunks::<4>().0 {
        let corners = q.each_ref().map(|v| Vec3::from_array(v.pos));
        let normal = (corners[1] - corners[0])
            .cross(corners[2] - corners[0])
            .normalize_or_zero();
        let color = shaded(q[0].color, face_shade(normal));
        quads.push(SceneQuad {
            corners,
            uv: q.each_ref().map(|v| v.uv),
            color,
            normal,
            cull: normal != Vec3::ZERO,
            translucent: (color >> 24) < 0xFF,
        });
    }
}

#[cfg(any(test, feature = "test-support"))]
impl crate::game::ClientGame<'_> {
    /// The live particles of the mod's scene `id`: positions, previous positions and ages.
    pub fn scene_particles(&self, owner: &str, id: u32) -> Vec<([f64; 3], [f64; 3], i32)> {
        let scenes = self.client.live_scenes.0.borrow();
        scenes
            .live
            .iter()
            .find(|l| l.owner == owner && l.id == id)
            .map(|l| {
                l.engine
                    .live()
                    .map(|p| (p.position, p.previous, p.age))
                    .collect()
            })
            .unwrap_or_default()
    }
    /// The tick the mod's scene `id` last ran, when it is kept.
    pub fn scene_tick(&self, owner: &str, id: u32) -> Option<u64> {
        let scenes = self.client.live_scenes.0.borrow();
        scenes
            .live
            .iter()
            .find(|l| l.owner == owner && l.id == id)
            .map(|l| l.tick)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::{SceneBox, SceneLine};

    fn line() -> SceneLine {
        SceneLine::new([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 0xFFFF_FFFF, 2.0)
    }

    fn box_() -> SceneBox {
        SceneBox::filled([0.0; 3], [1.0; 3], 0x80FF_FFFF)
    }

    fn scene(lines: Vec<SceneLine>, boxes: Vec<SceneBox>) -> Scene {
        Scene::new(Vec::new()).with_lines(lines).with_boxes(boxes)
    }

    /// Lines and boxes alone never make a scene live so blocks-and-annotations scenes keep no state.
    #[test]
    fn lines_and_boxes_alone_do_not_make_a_scene_live() {
        let scene = scene(vec![line()], vec![box_()]);
        assert!(!lives(&scene));
        assert!(!lives(
            &scene
                .clone()
                .with_clock(SceneClock::new(1, 0, 0.0).animate_blocks(false))
        ));
        assert!(lives(&scene.with_clock(SceneClock::new(1, 0, 0.0))));
    }

    /// Caps and primitive validity (including `min > max` and filled-box widths) fail by name while exact caps and zero-size boxes pass.
    #[test]
    fn check_primitives_refuses_caps_and_bad_input_by_name() {
        assert_eq!(check_primitives(&scene(Vec::new(), Vec::new())), Ok(()));
        assert_eq!(check_primitives(&scene(vec![line()], vec![box_()])), Ok(()));
        assert_eq!(
            check_primitives(&scene(vec![line(); SCENE_MAX_LINES], Vec::new())),
            Ok(()),
            "an exact cap is accepted"
        );
        assert_eq!(
            check_primitives(&scene(vec![line(); SCENE_MAX_LINES + 1], Vec::new())),
            Err(SceneError::TooManyLines)
        );
        assert_eq!(
            check_primitives(&scene(Vec::new(), vec![box_(); SCENE_MAX_BOXES + 1])),
            Err(SceneError::TooManyBoxes)
        );

        for bad in [
            SceneLine::new([f32::NAN, 0.0, 0.0], [1.0, 0.0, 0.0], 0xFF, 2.0),
            SceneLine::new([0.0; 3], [f32::INFINITY, 0.0, 0.0], 0xFF, 2.0),
            SceneLine::new([0.0; 3], [1.0, 0.0, 0.0], 0xFF, 0.0),
            SceneLine::new([0.0; 3], [1.0, 0.0, 0.0], 0xFF, -1.0),
            SceneLine::new([0.0; 3], [1.0, 0.0, 0.0], 0xFF, f32::NAN),
            SceneLine::new([0.0; 3], [1.0, 0.0, 0.0], 0xFF, f32::INFINITY),
        ] {
            assert_eq!(
                check_primitives(&scene(vec![line(), bad], Vec::new())),
                Err(SceneError::BadLine { index: 1 }),
                "{bad:?}"
            );
        }

        let mut filled_zero_width = SceneBox::filled([0.0; 3], [1.0; 3], 0xFF);
        filled_zero_width.width = 0.0;
        for bad in [
            SceneBox::filled([0.0, 0.0, 0.0], [f32::NAN, 1.0, 1.0], 0xFF),
            SceneBox::outline([0.0; 3], [1.0, 1.0, 1.0], 0xFF, 0.0),
            SceneBox::outline([0.0; 3], [1.0, 1.0, 1.0], 0xFF, f32::INFINITY),
            filled_zero_width,
            // `min` beyond `max` on one axis.
            SceneBox::filled([0.0, 2.0, 0.0], [1.0, 1.0, 1.0], 0xFF),
        ] {
            assert_eq!(
                check_primitives(&scene(Vec::new(), vec![box_(), bad])),
                Err(SceneError::BadBox { index: 1 }),
                "{bad:?}"
            );
        }
        // A zero-size box (min == max) is allowed: its faces are degenerate, not invalid.
        assert_eq!(
            check_primitives(&scene(
                Vec::new(),
                vec![SceneBox::filled([1.0; 3], [1.0; 3], 0xFF)]
            )),
            Ok(())
        );
    }
}
