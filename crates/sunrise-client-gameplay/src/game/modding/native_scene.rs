//! A few blocks drawn in a screen as a small scene seen from an angle: what
//! Create's Ponder shows its machines in (docs/native-mods.md, "Scenes in
//! screens"). The blocks' models and their mod block entities' drawing are
//! projected into the GUI with their own depth, as the smithing screen draws
//! its armour stand.
use super::native_block_entity_draw::BlockEntityDraw;
use crate::game::ClientGame;
use glam::{Mat4, Vec3};
use mod_api::{BlockEntityDataView, SceneBox, SceneLine, SceneView};
use sunrise_client::hud_layout::abgr;
use sunrise_client::{block_entity_render::diffuse_lights, hud::HudBatch};
use sunrise_level::fast_hash::FxHashMap;
use sunrise_world::level::data::state_flags;
/// Prepared scene data. Entity fields remain borrowed for the duration of the draw.
pub struct SceneBlock<'a> {
    pub pos: [i32; 3],
    pub state: sunrise_world::registry::BlockStateId,
    pub entity: Option<&'a mod_api::SceneBlockEntity>,
}

/// A quad in the scene's blocks, before it is seen: its corners, UVs in the
/// atlas, ABGR colour, and its outward normal.
pub(in crate::game) struct ProjectedQuad {
    depth: f32,
    pub(in crate::game) corners: [[f32; 3]; 4],
    pub(in crate::game) uv: [[f32; 2]; 4],
    pub(in crate::game) color: u32,
    pub(in crate::game) translucent: bool,
}

pub(in crate::game) struct SceneQuad {
    pub(in crate::game) corners: [Vec3; 4],
    pub(in crate::game) uv: [[f32; 2]; 4],
    pub(in crate::game) color: u32,
    pub(in crate::game) normal: Vec3,
    /// Dropped when it faces away: block model faces, and the quads a block
    /// entity marks for culling as `entity.wgsl` does (`CULL_BACK`,
    /// `SHADED_CULL_W`). Other quads draw both sides, as in the world.
    pub(in crate::game) cull: bool,
    /// True when the quad draws after opaque depth writes in the translucent depth-tested pass.
    pub(in crate::game) translucent: bool,
}

/// The GUI transform of `view` in the box `rect` (x0, y0, x1, y1): the view's
/// centre at the box's middle, a block `scale` pixels across. Unturned, the
/// scene is seen from the north looking south, as a player at yaw 0 sees it,
/// up the screen's up; `yaw` turns it counterclockwise seen from above, and
/// `pitch` tilts its top towards the viewer. The GUI's y runs down and its z
/// towards the viewer, so the point reflection keeps the picture unmirrored.
pub fn scene_matrix(rect: [f32; 4], view: SceneView) -> Mat4 {
    let middle = Vec3::new((rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0, 0.0);
    Mat4::from_translation(middle)
        * Mat4::from_scale(Vec3::splat(-view.scale))
        * Mat4::from_rotation_x(-view.pitch.to_radians()) // java-math: mod scene camera, not vanilla
        * Mat4::from_rotation_y(view.yaw.to_radians()) // java-math: mod scene camera, not vanilla
        * Mat4::from_translation(-Vec3::from_array(view.center))
}

/// The step a model face's direction points: the model's `Direction` lists
/// its sides in the order the game's does.
fn step(direction: sunrise_assets::model::Direction) -> [i32; 3] {
    sunrise_core::geometry::Direction::ALL[direction as usize].normal()
}

/// Whether a face of the scene block at `pos` that culls toward `toward` is hidden: its
/// neighbour that way is a solid block of the scene. A neighbour past the edge of the `i32`
/// positions does not exist and is not solid, so the face is kept; the mod-supplied position
/// never overflows (#6416).
fn face_culled(pos: [i32; 3], toward: [i32; 3], solid: impl Fn([i32; 3]) -> bool) -> bool {
    let [x, y, z] = [0, 1, 2].map(|i| pos[i].checked_add(toward[i]));
    match (x, y, z) {
        (Some(x), Some(y), Some(z)) => solid([x, y, z]),
        _ => false,
    }
}

/// How bright a face is with `normal` (world space, unit), as blocks are
/// shaded: 1 for the top, 0.5 underneath, 0.8 north and south, 0.6 east and
/// west, in between for a slanted face.
pub(in crate::game::client_side) fn face_shade(normal: Vec3) -> f32 {
    let up = if normal.y > 0.0 { 1.0 } else { 0.5 };
    (normal.x * normal.x * 0.6 + normal.y * normal.y * up + normal.z * normal.z * 0.8).min(1.0)
}

/// `color` (ABGR) with its red, green and blue times `shade`.
pub(in crate::game::client_side) fn shaded(color: u32, shade: f32) -> u32 {
    let ch = |s: u32| (((color >> s & 255) as f32 * shade) as u32).min(255) << s;
    (color & 0xFF00_0000) | ch(0) | ch(8) | ch(16)
}

/// Build the read-only camera snapshot for a screen scene view (`DrawContext::draw_scene`).
pub(in crate::game::client_side) fn scene_camera(view: SceneView, partial: f32) -> mod_api::Camera {
    mod_api::Camera {
        position: view.center.map(f64::from),
        eye_height: 0.0,
        partial_tick: partial,
        yaw: view.yaw,
        pitch: view.pitch,
        roll: 0.0,
        fov_degrees: 0.0,
        near: 0.0,
        far: 0.0,
        view: sunrise_client::camera::view_matrix(view.yaw, view.pitch).to_cols_array(),
        projection: Mat4::IDENTITY.to_cols_array(),
        dimension: String::new(),
    }
}

/// Whether `scale` (GUI pixels per block) is drawable: finite and positive.
pub(in crate::game::client_side) fn valid_scale(scale: f32) -> bool {
    scale.is_finite() && scale > 0.0
}

/// Whether `rect` and `view` are finite with a positive `scale`; checked before lines and boxes so `BadView` wins first.
pub(in crate::game::client_side) fn valid_view(rect: [f32; 4], view: SceneView) -> bool {
    rect.iter().chain(&view.center).all(|v| v.is_finite())
        && view.yaw.is_finite()
        && view.pitch.is_finite()
        && valid_scale(view.scale)
}

/// The twelve edges of `[min, max]` in scene coordinates (four per axis, validated `min <= max`).
pub(in crate::game) fn box_edges(min: [f32; 3], max: [f32; 3]) -> [[[f32; 3]; 2]; 12] {
    let [x0, y0, z0] = min;
    let [x1, y1, z1] = max;
    let c = |x, y, z| [x, y, z];
    [
        // Four along x.
        [c(x0, y0, z0), c(x1, y0, z0)],
        [c(x0, y1, z0), c(x1, y1, z0)],
        [c(x0, y0, z1), c(x1, y0, z1)],
        [c(x0, y1, z1), c(x1, y1, z1)],
        // Four along y.
        [c(x0, y0, z0), c(x0, y1, z0)],
        [c(x1, y0, z0), c(x1, y1, z0)],
        [c(x0, y0, z1), c(x0, y1, z1)],
        [c(x1, y0, z1), c(x1, y1, z1)],
        // Four along z.
        [c(x0, y0, z0), c(x0, y0, z1)],
        [c(x1, y0, z0), c(x1, y0, z1)],
        [c(x0, y1, z0), c(x0, y1, z1)],
        [c(x1, y1, z0), c(x1, y1, z1)],
    ]
}

/// Six flat, unshaded, double-sided quads for `[min, max]` sampled at `uv` in ABGR `argb` (validated `min <= max`).
pub(in crate::game) fn box_faces(
    min: [f32; 3],
    max: [f32; 3],
    argb: u32,
    uv: [[f32; 2]; 4],
) -> [SceneQuad; 6] {
    let [x0, y0, z0] = min;
    let [x1, y1, z1] = max;
    let color = abgr(argb);
    let translucent = (argb >> 24) < 0xFF;
    let face = |corners: [[f32; 3]; 4], normal: Vec3| SceneQuad {
        corners: corners.map(Vec3::from_array),
        uv,
        color,
        normal,
        cull: false,
        translucent,
    };
    [
        face(
            [[x0, y0, z0], [x0, y0, z1], [x0, y1, z1], [x0, y1, z0]],
            Vec3::NEG_X,
        ),
        face(
            [[x1, y0, z1], [x1, y0, z0], [x1, y1, z0], [x1, y1, z1]],
            Vec3::X,
        ),
        face(
            [[x0, y0, z1], [x0, y0, z0], [x1, y0, z0], [x1, y0, z1]],
            Vec3::NEG_Y,
        ),
        face(
            [[x0, y1, z0], [x0, y1, z1], [x1, y1, z1], [x1, y1, z0]],
            Vec3::Y,
        ),
        face(
            [[x1, y0, z0], [x0, y0, z0], [x0, y1, z0], [x1, y1, z0]],
            Vec3::NEG_Z,
        ),
        face(
            [[x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]],
            Vec3::Z,
        ),
    ]
}

/// Screen-space quad of `p0`->`p1` (`width` px wide, per-end depth): `Ok(None)` if degenerate in XY, `Err(())` if non-finite.
pub(in crate::game) fn line_quad(
    p0: Vec3,
    p1: Vec3,
    color: u32,
    width: f32,
    uv: [[f32; 2]; 4],
) -> Result<Option<ProjectedQuad>, ()> {
    let d = p1 - p0;
    // `hypot` keeps a long line's length finite where `d.x * d.x` would overflow.
    let len = d.x.hypot(d.y);
    if !len.is_finite() {
        return Err(());
    }
    if len <= f32::EPSILON {
        return Ok(None);
    }
    let half = width * 0.5 / len;
    let (nx, ny) = (-d.y * half, d.x * half);
    let corners = [
        Vec3::new(p0.x - nx, p0.y - ny, p0.z),
        Vec3::new(p1.x - nx, p1.y - ny, p1.z),
        Vec3::new(p1.x + nx, p1.y + ny, p1.z),
        Vec3::new(p0.x + nx, p0.y + ny, p0.z),
    ];
    let depth = p0.z * 0.5 + p1.z * 0.5;
    if !depth.is_finite() || !corners.iter().all(|v| v.is_finite()) {
        return Err(());
    }
    Ok(Some(ProjectedQuad {
        depth,
        corners: corners.map(|v| v.to_array()),
        uv,
        color,
        translucent: (color >> 24) < 0xFF,
    }))
}

/// Project `from`->`to` through `m` into `out`, returning `None` if endpoints or extruded corners overflow.
fn project_one_line(
    out: &mut Vec<ProjectedQuad>,
    m: Mat4,
    from: [f32; 3],
    to: [f32; 3],
    argb: u32,
    width: f32,
    uv: [[f32; 2]; 4],
) -> Option<()> {
    let p0 = m.transform_point3(Vec3::from_array(from));
    let p1 = m.transform_point3(Vec3::from_array(to));
    if !(p0.is_finite() && p1.is_finite()) {
        return None;
    }
    let d = p1 - p0;
    if !(d.x.is_finite() && d.y.is_finite()) {
        // Finite ends whose screen difference overflows: refuse, as a block quad does.
        return None;
    }
    match line_quad(p0, p1, abgr(argb), width, uv) {
        Ok(Some(q)) => out.push(q),
        Ok(None) => {}
        Err(()) => return None,
    }
    Some(())
}

/// Projected scene annotations partitioned into depth-tested opaque, depth-tested translucent, and overlay quads.
#[derive(Default)]
pub(in crate::game) struct ProjectedAnnotations {
    pub(in crate::game) opaque: Vec<ProjectedQuad>,
    pub(in crate::game) translucent: Vec<ProjectedQuad>,
    pub(in crate::game) top: Vec<ProjectedQuad>,
}

/// Projected scene geometry partitioned into depth-tested opaque, depth-tested translucent, and overlay passes.
pub(in crate::game) struct ProjectedScene {
    pub(in crate::game) opaque: Vec<ProjectedQuad>,
    pub(in crate::game) translucent: Vec<ProjectedQuad>,
    pub(in crate::game) top: Vec<ProjectedQuad>,
}

/// Project `lines` and `boxes` through `m` into opaque, translucent, and overlay buckets, or `None` on overflow.
pub(in crate::game) fn project_annotations(
    lines: &[SceneLine],
    boxes: &[SceneBox],
    m: Mat4,
    white: [[f32; 2]; 4],
) -> Option<ProjectedAnnotations> {
    let mut out = ProjectedAnnotations::default();
    for b in boxes {
        let dst = if b.always_on_top {
            &mut out.top
        } else if (b.argb >> 24) < 0xFF {
            &mut out.translucent
        } else {
            &mut out.opaque
        };
        if b.outline {
            for [from, to] in box_edges(b.min, b.max) {
                project_one_line(dst, m, from, to, b.argb, b.width, white)?;
            }
        } else {
            project_quads_into(dst, box_faces(b.min, b.max, b.argb, white), m)?;
        }
    }
    for line in lines {
        let dst = if line.always_on_top {
            &mut out.top
        } else if (line.argb >> 24) < 0xFF {
            &mut out.translucent
        } else {
            &mut out.opaque
        };
        project_one_line(dst, m, line.from, line.to, line.argb, line.width, white)?;
    }
    Some(out)
}

impl ClientGame<'_> {
    /// Draw scene `blocks`, `extra` quads, and pre-projected `annotations` into `rect` under `view` using an isolated depth pass (opaque then translucent) and a shared clip. API 422.
    pub(in crate::game::client_side) fn draw_scene_quads(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
        rect: [f32; 4],
        blocks: &[SceneBlock<'_>],
        annotations: ProjectedAnnotations,
        view: SceneView,
        clock: Option<(i64, f32, f64)>,
        extra: impl FnOnce(&mut Vec<SceneQuad>, &mod_api::WorldRenderView<'_>),
    ) -> Result<(), mod_api::SceneError> {
        if !self.common.native_window() {
            return Err(mod_api::SceneError::Unavailable);
        }
        if !valid_view(rect, view) {
            return Err(mod_api::SceneError::BadView);
        }
        let (game_time, partial, animation_time) = clock.unwrap_or_else(|| {
            (
                self.level_data.game_time,
                self.common.clock.fraction() as f32,
                self.animation_time(),
            )
        });
        let camera = scene_camera(view, partial);
        let render_view = mod_api::WorldRenderView::new(
            &camera,
            None,
            partial,
            game_time,
            animation_time,
            false,
            &[],
        );
        // The Game boundary prepared every state before any drawing began.
        let occupied: FxHashMap<[i32; 3], _> = // LOOKUP
            blocks.iter().map(|b| (b.pos, b.state)).collect();
        let solid = |pos: [i32; 3]| {
            occupied.get(&pos).is_some_and(|&state| {
                self.common.res.behaviours().facts(state).flags & state_flags::SOLID_RENDER != 0
            })
        };
        let grass = self.client.client_pack.item_renderer.grass_color(0.5, 1.0) as u32;
        let tables = &self.client.client_pack.context.mesh.tables;
        let mut quads = Vec::new();
        for block in blocks {
            let at = Vec3::new(
                block.pos[0] as f32,
                block.pos[1] as f32,
                block.pos[2] as f32,
            );
            let Ok(models) = self
                .client
                .client_pack
                .render
                .model_catalog
                .collect_seeded(block.state, 42)
            else {
                continue;
            };
            for face in models.iter().flat_map(|(_, model)| &model.faces) {
                if let Some(cull) = face.quad.cull
                    && face_culled(block.pos, step(cull), solid)
                {
                    continue;
                }
                let Some(name) = self.client.client_pack.layer_names.get(&face.layer) else {
                    continue;
                };
                let Some(sprite) = self.client.gui.atlas.sprites.get(name) else {
                    continue;
                };
                let [nx, ny, nz] = step(face.quad.facing);
                let normal = Vec3::new(nx as f32, ny as f32, nz as f32);
                let mut color = shaded(0xFFFF_FFFF, face_shade(normal));
                if let Some(t) = tables.default_tint(block.state, face.quad.tint_index, grass) {
                    color = sunrise_client::hud_layout::multiply(
                        color,
                        sunrise_client::mobs::render::abgr(t),
                    );
                }
                quads.push(SceneQuad {
                    corners: face.quad.positions.map(|p| at + Vec3::from_array(p)),
                    uv: face.quad.uv.map(|uv| {
                        [
                            sprite.u0 + uv[0] * (sprite.u1 - sprite.u0),
                            sprite.v0 + uv[1] * (sprite.v1 - sprite.v0),
                        ]
                    }),
                    color,
                    normal,
                    cull: true,
                    translucent: face.translucent
                        || self.client.gui.atlas.translucent.contains(name),
                });
            }
            if let Some(entity) = block.entity {
                let entity = BlockEntityDataView::new(entity);
                let name = &*self.common.res.facts().get(block.state).name;
                let mut draw = BlockEntityDraw::posed_with_view(
                    render_view,
                    240 | 240 << 8,
                    block.pos,
                    Mat4::IDENTITY,
                    diffuse_lights(false),
                    Vec::new(),
                )
                .with_quad_budget(self.entity_quad_capacity(), 0);
                self.native_block_entity_submit(
                    lp,
                    block.pos,
                    name,
                    block.state,
                    entity,
                    &mut draw,
                );
                // Its text's new glyphs upload with this screen's batch.
                batch
                    .patches
                    .append(&mut self.client.text_patches.borrow_mut());
                let placed = draw.into_placed(at);
                for q in placed.as_chunks::<4>().0 {
                    let corners = q.each_ref().map(|v| Vec3::from_array(v.pos));
                    let [nx, ny, nz, w] = q[0].normal;
                    let mut normal = (corners[1] - corners[0])
                        .cross(corners[2] - corners[0])
                        .normalize_or_zero();
                    if normal == Vec3::ZERO {
                        normal = Vec3::new(f32::from(nx), f32::from(ny), f32::from(nz))
                            .normalize_or_zero();
                    }
                    // `entity.wgsl`: |w| >= 0.5 is shaded by the normal; smaller
                    // keeps the colour baked in (quads, cubes, items, text).
                    let unbaked = w.unsigned_abs() >= 64;
                    let color = if unbaked {
                        shaded(q[0].color, face_shade(normal))
                    } else {
                        q[0].color
                    };
                    quads.push(SceneQuad {
                        corners,
                        uv: q.each_ref().map(|v| v.uv),
                        color,
                        normal,
                        cull: sunrise_client_render::mesher::culls_back_faces(w),
                        translucent: (color >> 24) < 0xFF,
                    });
                }
            }
        }
        extra(&mut quads, &render_view);
        let m = scene_matrix(rect, view);
        let projected = compose_scene(quads, annotations, m).ok_or(mod_api::SceneError::BadView)?;
        let scene_start = batch.vertices.len();
        for face in projected.opaque {
            batch.quad_3d(face.corners, face.uv, face.color);
        }
        let translucent_start = batch.vertices.len();
        for face in projected.translucent {
            batch.quad_3d(face.corners, face.uv, face.color);
        }
        batch.depth_scene_since(scene_start, translucent_start);
        if !projected.top.is_empty() {
            for face in projected.top {
                // No depth to test: drawn over the scene as far-to-near sorted quads.
                batch.quad_3d(
                    face.corners.map(|[x, y, _]| [x, y, 0.0]),
                    face.uv,
                    face.color,
                );
            }
        }
        batch.clip_since(scene_start, rect[0], rect[1], rect[2], rect[3]);
        Ok(())
    }
}

/// Project `quads` through `m` in place (`size_of::<ProjectedQuad>() <= size_of::<SceneQuad>()`), dropping culled back-faces and refusing any non-finite result.
fn project_quads_unsorted(quads: Vec<SceneQuad>, m: Mat4) -> Option<Vec<ProjectedQuad>> {
    let seen: Vec<ProjectedQuad> = quads
        .into_iter()
        .filter(|q| !q.cull || m.transform_vector3(q.normal).z > 0.0)
        .map(|q| {
            let p = q.corners.map(|c| m.transform_point3(c));
            let depth = (p.iter().map(|v| f64::from(v.z)).sum::<f64>() * 0.25) as f32;
            ProjectedQuad {
                depth,
                corners: p.map(|v| v.to_array()),
                uv: q.uv,
                color: q.color,
                translucent: q.translucent,
            }
        })
        .collect();
    let finite = |q: &ProjectedQuad| {
        q.depth.is_finite() && q.corners.iter().flatten().all(|v| v.is_finite())
    };
    seen.iter().all(finite).then_some(seen)
}

/// Project `quads` through `m` into `out`, dropping culled back-faces and refusing any non-finite corner or mean depth.
fn project_quads_into(
    out: &mut Vec<ProjectedQuad>,
    quads: impl IntoIterator<Item = SceneQuad>,
    m: Mat4,
) -> Option<()> {
    for q in quads {
        if !q.cull || m.transform_vector3(q.normal).z > 0.0 {
            let p = q.corners.map(|c| m.transform_point3(c));
            let depth = (p.iter().map(|v| f64::from(v.z)).sum::<f64>() * 0.25) as f32;
            if !depth.is_finite() || !p.iter().all(|v| v.is_finite()) {
                return None;
            }
            out.push(ProjectedQuad {
                depth,
                corners: p.map(|v| v.to_array()),
                uv: q.uv,
                color: q.color,
                translucent: q.translucent,
            });
        }
    }
    Some(())
}

/// Project `quads` through `m`, drop culled back-faces, and sort far-to-near, or return `None` if any quad overflows.
pub(in crate::game::client_side) fn project_quads(
    quads: Vec<SceneQuad>,
    m: Mat4,
) -> Option<Vec<ProjectedQuad>> {
    let mut seen = project_quads_unsorted(quads, m)?;
    seen.sort_by(|a, b| a.depth.total_cmp(&b.depth));
    Some(seen)
}

/// Project `quads` through `m`, merge pre-projected `annotations`, and sort opaque, translucent, and overlay passes far-to-near.
pub(in crate::game) fn compose_scene(
    quads: Vec<SceneQuad>,
    mut annotations: ProjectedAnnotations,
    m: Mat4,
) -> Option<ProjectedScene> {
    let mut opaque = project_quads_unsorted(quads, m)?;
    let mut translucent = Vec::new();
    if opaque.iter().any(|q| q.translucent) {
        let mut kept = Vec::with_capacity(opaque.len());
        for q in opaque {
            if q.translucent {
                translucent.push(q);
            } else {
                kept.push(q);
            }
        }
        opaque = kept;
    }
    opaque.append(&mut annotations.opaque);
    if translucent.is_empty() {
        translucent = annotations.translucent;
    } else {
        translucent.append(&mut annotations.translucent);
    }
    let mut top = annotations.top;
    opaque.sort_by(|a, b| a.depth.total_cmp(&b.depth));
    if !translucent.is_empty() {
        translucent.sort_by(|a, b| a.depth.total_cmp(&b.depth));
    }
    if !top.is_empty() {
        top.sort_by(|a, b| a.depth.total_cmp(&b.depth));
    }
    Some(ProjectedScene {
        opaque,
        translucent,
        top,
    })
}

/// Project scene `quads`, `lines`, and `boxes` through `m` into far-to-near sorted opaque, translucent, and overlay passes, or `None` on overflow.
#[cfg(test)]
pub(in crate::game) fn project_scene(
    quads: Vec<SceneQuad>,
    lines: &[SceneLine],
    boxes: &[SceneBox],
    m: Mat4,
    white: [[f32; 2]; 4],
) -> Option<ProjectedScene> {
    let annotations = project_annotations(lines, boxes, m, white)?;
    compose_scene(quads, annotations, m)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #6416: a block at either `i32` edge keeps the face that culls past the edge, with no
    /// overflow, though every position there would be solid; inside, a solid neighbour hides it.
    #[test]
    fn a_face_culled_past_the_i32_edge_is_kept() {
        let all_solid = |_: [i32; 3]| true;
        for (pos, toward) in [
            ([i32::MAX, 0, 0], [1, 0, 0]),
            ([0, i32::MIN, 0], [0, -1, 0]),
            ([0, 0, i32::MAX], [0, 0, 1]),
        ] {
            assert!(
                !face_culled(pos, toward, all_solid),
                "{pos:?} toward {toward:?}"
            );
        }
        assert!(face_culled([i32::MAX, 0, 0], [-1, 0, 0], all_solid));
        let only = |at: [i32; 3]| at == [1, 2, 3];
        assert!(face_culled([0, 2, 3], [1, 0, 0], only));
        assert!(!face_culled([0, 2, 3], [-1, 0, 0], only));
    }

    fn view(yaw: f32, pitch: f32) -> SceneView {
        SceneView::new([0.5, 0.5, 0.5], yaw, pitch, 20.0)
    }

    /// Unturned, the scene is seen from the north as a player at yaw 0 sees
    /// it: the centre in the box's middle, up up the screen, east to the
    /// viewer's left, south away and its north face towards the viewer.
    #[test]
    fn an_unturned_scene_is_seen_from_the_north() {
        let m = scene_matrix([0.0, 0.0, 100.0, 60.0], view(0.0, 0.0));
        let at = |p: [f32; 3]| m.transform_point3(Vec3::from_array(p));
        assert_eq!(at([0.5, 0.5, 0.5]), Vec3::new(50.0, 30.0, 0.0));
        assert!(at([0.5, 1.5, 0.5]).y < 30.0, "up is up the screen");
        assert!(at([1.5, 0.5, 0.5]).x < 50.0, "east is on the left");
        assert!(at([0.5, 0.5, 1.5]).z < 0.0, "south is away");
        assert!(
            m.transform_vector3(Vec3::NEG_Z).z > 0.0,
            "the north face is seen"
        );
        assert!(
            m.transform_vector3(Vec3::Y).z.abs() < 1e-5,
            "the top is edge on"
        );
    }

    /// A tilt shows the top and hides the bottom; a quarter turn brings the
    /// east face round to the viewer (counterclockwise seen from above: east
    /// goes to the north, the side the viewer is on).
    #[test]
    fn pitch_shows_the_top_and_yaw_turns_the_scene() {
        let tilted = scene_matrix([0.0, 0.0, 100.0, 100.0], view(0.0, 30.0));
        assert!(tilted.transform_vector3(Vec3::Y).z > 0.0);
        assert!(tilted.transform_vector3(Vec3::NEG_Y).z < 0.0);
        let turned = scene_matrix([0.0, 0.0, 100.0, 100.0], view(90.0, 0.0));
        assert!(turned.transform_vector3(Vec3::X).z > 0.99);
    }

    fn quad(z: f32, color: u32, normal: Vec3, cull: bool) -> SceneQuad {
        SceneQuad {
            corners: [Vec3::new(0.0, 0.0, z); 4],
            uv: [[0.0; 2]; 4],
            color,
            normal,
            cull,
            translucent: false,
        }
    }

    /// Faces turned away are dropped when they cull, the rest come far to near, and quads at one
    /// depth keep the order they came in.
    #[test]
    fn project_quads_drops_back_faces_and_sorts_far_to_near_stably() {
        let towards = Vec3::Z; // faces the viewer under the identity
        let away = Vec3::NEG_Z;
        let quads = vec![
            quad(5.0, 1, towards, true),
            quad(9.0, 2, towards, true),
            quad(5.0, 3, towards, true),
            quad(1.0, 4, away, true),
            quad(2.0, 5, away, false),
        ];
        let seen = project_quads(quads, Mat4::IDENTITY).unwrap();
        // Depth is z: the smaller z is farther. Culled quad 4 is gone; 5 does not cull.
        let colors: Vec<_> = seen.iter().map(|q| q.color).collect();
        assert_eq!(colors, [5, 1, 3, 2]);
    }

    #[test]
    fn project_quads_refuses_a_quad_that_does_not_stay_finite() {
        let mut turned = Mat4::IDENTITY;
        turned.x_axis.x = f32::MAX;
        let quads = vec![quad(0.0, 1, Vec3::Z, false), {
            let mut far = quad(0.0, 2, Vec3::Z, false);
            far.corners[0].x = f32::MAX;
            far
        }];
        assert!(project_quads(quads, turned).is_none());
    }

    #[test]
    fn faces_are_shaded_as_blocks_are() {
        assert_eq!(face_shade(Vec3::Y), 1.0);
        assert_eq!(face_shade(Vec3::NEG_Y), 0.5);
        assert!((face_shade(Vec3::Z) - 0.8).abs() < 1e-6);
        assert!((face_shade(Vec3::X) - 0.6).abs() < 1e-6);
        assert_eq!(shaded(0xFF80_4020, 0.5), 0xFF40_2010);
    }

    #[test]
    fn valid_scale_accepts_only_finite_positive_values() {
        for ok in [f32::MIN_POSITIVE, 0.5, 20.0, f32::MAX] {
            assert!(valid_scale(ok), "expected valid scale: {ok}");
        }
        for bad in [0.0, -0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(!valid_scale(bad), "expected invalid scale: {bad}");
        }
    }

    /// A solid annotation samples the atlas's white pixel; any fixed UV shows here.
    fn white() -> [[f32; 2]; 4] {
        [[0.5, 0.5]; 4]
    }

    /// A line extrudes a `width`-pixel screen-space quad perpendicular to its XY projection with per-end depth and mean sort depth.
    #[test]
    fn a_line_extrudes_a_width_pixel_quad_perpendicular_to_its_projection() {
        let q = line_quad(
            Vec3::new(10.0, 20.0, 3.0),
            Vec3::new(14.0, 20.0, 7.0),
            abgr(0x8011_2233),
            4.0,
            white(),
        )
        .unwrap()
        .expect("a horizontal line has a width");
        // Horizontal, so the width is vertical: two pixels either side.
        assert_eq!(
            q.corners,
            [
                [10.0, 18.0, 3.0],
                [14.0, 18.0, 7.0],
                [14.0, 22.0, 7.0],
                [10.0, 22.0, 3.0]
            ]
        );
        assert_eq!(q.depth, 5.0, "the ends' mean depth");
        assert_eq!(q.color, abgr(0x8011_2233));
        assert!(q.translucent);
        // A vertical line extrudes horizontally.
        let v = line_quad(
            Vec3::new(20.0, 10.0, 0.0),
            Vec3::new(20.0, 14.0, 0.0),
            0xFFFF_FFFF,
            4.0,
            white(),
        )
        .unwrap()
        .expect("a vertical line has a width");
        assert_eq!(v.corners[0], [22.0, 10.0, 0.0]);
        assert_eq!(v.corners[1], [22.0, 14.0, 0.0]);
        assert_eq!(v.corners[2], [18.0, 14.0, 0.0]);
        assert_eq!(v.corners[3], [18.0, 10.0, 0.0]);
        assert!(!v.translucent);
    }

    /// A line whose ends project to the same screen point draws nothing and produces no NaN.
    #[test]
    fn a_line_that_projects_to_a_point_draws_nothing() {
        let uv = white();
        for (p0, p1) in [
            (Vec3::ZERO, Vec3::ZERO),
            // Along the view axis: the same screen point at two depths.
            (Vec3::new(3.0, 4.0, 0.0), Vec3::new(3.0, 4.0, 9.0)),
        ] {
            let q = line_quad(p0, p1, 0xFF_FFFF, 8.0, uv);
            assert!(matches!(q, Ok(None)), "{p0} -> {p1} draws nothing, not NaN");
        }
    }

    /// A line preserves endpoint depths so behind-face lines sort farther and front lines sort nearer.
    #[test]
    fn a_line_keeps_the_depth_of_its_ends() {
        let uv = white();
        let front_face = 5.0;
        let behind = line_quad(
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::new(4.0, 0.0, 2.0),
            0xFF,
            2.0,
            uv,
        )
        .unwrap()
        .unwrap();
        let in_front = line_quad(
            Vec3::new(0.0, 0.0, 9.0),
            Vec3::new(4.0, 0.0, 10.0),
            0xFF,
            2.0,
            uv,
        )
        .unwrap()
        .unwrap();
        assert!(behind.depth < front_face);
        assert!(in_front.depth > front_face);
        let extreme = line_quad(
            Vec3::new(0.0, 0.0, f32::MAX),
            Vec3::new(4.0, 0.0, f32::MAX),
            0xFF,
            2.0,
            uv,
        )
        .unwrap()
        .unwrap();
        assert_eq!(extreme.depth, f32::MAX);
    }

    /// A filled box builds six unculled axis-aligned faces in ABGR using the box's eight corners.
    #[test]
    fn a_filled_box_makes_its_six_faces() {
        let faces = box_faces([1.0, 2.0, 3.0], [4.0, 5.0, 6.0], 0x8011_2233, white());
        assert_eq!(faces.len(), 6);
        let color = abgr(0x8011_2233);
        assert!(
            faces
                .iter()
                .all(|f| f.color == color && !f.cull && f.translucent)
        );
        let mut corners: Vec<[f32; 3]> = faces
            .iter()
            .flat_map(|f| f.corners.map(|c| c.to_array()))
            .collect();
        corners.sort_by(|a, b| a.partial_cmp(b).unwrap());
        corners.dedup();
        let mut expected: Vec<[f32; 3]> = [1.0, 4.0]
            .iter()
            .flat_map(|&x| {
                [2.0, 5.0]
                    .iter()
                    .flat_map(move |&y| [3.0, 6.0].iter().map(move |&z| [x, y, z]))
            })
            .collect();
        expected.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(corners, expected);
    }

    /// An outline box builds twelve edges, four along each axis, connecting the box's eight corners.
    #[test]
    fn an_outline_box_makes_twelve_edges() {
        let min = [1.0, 2.0, 3.0];
        let max = [4.0, 5.0, 6.0];
        let edges = box_edges(min, max);
        assert_eq!(edges.len(), 12);
        let mut axis = [0usize; 3];
        for [from, to] in edges {
            let differ = (0..3).filter(|&i| from[i] != to[i]).collect::<Vec<_>>();
            assert_eq!(
                differ.len(),
                1,
                "an edge runs along one axis: {from:?} {to:?}"
            );
            let i = differ[0];
            axis[i] += 1;
            // Both ends sit on the box's corners.
            for end in [from, to] {
                assert!((0..3).all(|j| end[j] == min[j] || end[j] == max[j]));
            }
            assert_eq!(from[i].min(to[i]), min[i]);
            assert_eq!(from[i].max(to[i]), max[i]);
        }
        assert_eq!(axis, [4, 4, 4], "four edges along each axis");
    }

    /// With zero annotations, `project_scene` matches `project_quads`'s far-to-near order with empty translucent and overlay passes.
    #[test]
    fn project_scene_zero_annotations_matches_project_quads_depth_order() {
        let towards = Vec3::Z;
        let away = Vec3::NEG_Z;
        let make_quads = || {
            vec![
                quad(5.0, 1, towards, true),
                quad(9.0, 2, towards, true),
                quad(5.0, 3, towards, true),
                quad(1.0, 4, away, true),
                quad(2.0, 5, away, false),
            ]
        };
        let baseline = project_quads(make_quads(), Mat4::IDENTITY).unwrap();
        let projected = project_scene(make_quads(), &[], &[], Mat4::IDENTITY, white()).unwrap();
        assert!(projected.translucent.is_empty());
        assert!(
            projected.top.is_empty(),
            "zero annotations emit no overlay pass"
        );
        let baseline_summary: Vec<_> = baseline.iter().map(|q| (q.color, q.depth)).collect();
        let seen_summary: Vec<_> = projected
            .opaque
            .iter()
            .map(|q| (q.color, q.depth))
            .collect();
        assert_eq!(seen_summary, baseline_summary);
        assert_eq!(
            projected.opaque.iter().map(|q| q.color).collect::<Vec<_>>(),
            [5, 1, 3, 2]
        );
    }

    /// `project_scene` sorts opaque, translucent, and overlay passes far-to-near with stable equal-depth tie-breaking.
    #[test]
    fn project_scene_sorts_quads_boxes_and_lines_far_to_near_stably() {
        let towards = Vec3::Z;
        let away = Vec3::NEG_Z;
        let quads = vec![
            quad(5.0, 10, towards, true),
            quad(8.0, 20, towards, true),
            quad(5.0, 30, towards, true),
            quad(0.0, 40, away, true), // culled
            quad(2.0, 50, away, false),
        ];
        let depth_box_argb = 0x8011_2233;
        let behind_line_argb = 0xFFAA_0001;
        let tied_line_argb = 0xFFAA_0002;
        let front_line_argb = 0xFFAA_0003;
        let translucent_line_argb = 0x80AA_0004;
        let top_near_argb = 0xFFBB_0001;
        let top_far_argb = 0xFFBB_0002;
        let top_mid_argb = 0xFFBB_0003;
        let lines = [
            SceneLine::new([0.0, 0.0, 9.5], [1.0, 0.0, 9.5], front_line_argb, 2.0),
            SceneLine::new([0.0, 0.0, 5.0], [1.0, 0.0, 5.0], tied_line_argb, 2.0),
            SceneLine::new([0.0, 0.0, 0.5], [1.0, 0.0, 0.5], behind_line_argb, 2.0),
            SceneLine::new([0.0, 0.0, 6.0], [1.0, 0.0, 6.0], translucent_line_argb, 2.0),
            SceneLine::new([0.0, 0.0, 7.0], [1.0, 0.0, 7.0], top_near_argb, 2.0)
                .always_on_top(true),
            SceneLine::new([0.0, 0.0, 1.0], [1.0, 0.0, 1.0], top_far_argb, 2.0).always_on_top(true),
        ];
        let boxes = [
            // Degenerate-in-Z box at z = 3.5 so all 6 faces sit at depth 3.5.
            SceneBox::filled([0.0, 0.0, 3.5], [1.0, 1.0, 3.5], depth_box_argb),
            // `always_on_top` filled box at z = 4.0 sits between top_far (1.0) and top_near (7.0).
            SceneBox::filled([0.0, 0.0, 4.0], [1.0, 1.0, 4.0], top_mid_argb).always_on_top(true),
        ];
        let projected = project_scene(quads, &lines, &boxes, Mat4::IDENTITY, white()).unwrap();
        assert!(
            projected
                .opaque
                .windows(2)
                .all(|w| w[0].depth.total_cmp(&w[1].depth).is_le()),
            "opaque depth pass must be sorted far-to-near"
        );
        let expected_opaque = vec![
            abgr(behind_line_argb), // z = 0.5
            50,                     // z = 2.0
            10,                     // z = 5.0 (quad 1)
            30,                     // z = 5.0 (quad 2, stable after quad 1)
            abgr(tied_line_argb),   // z = 5.0 (line, stable after quads)
            20,                     // z = 8.0
            abgr(front_line_argb),  // z = 9.5
        ];
        let actual_opaque: Vec<_> = projected.opaque.iter().map(|q| q.color).collect();
        assert_eq!(actual_opaque, expected_opaque);

        assert!(
            projected
                .translucent
                .windows(2)
                .all(|w| w[0].depth.total_cmp(&w[1].depth).is_le()),
            "translucent depth pass must be sorted far-to-near"
        );
        let mut expected_translucent = vec![abgr(depth_box_argb); 6]; // z = 3.5
        expected_translucent.push(abgr(translucent_line_argb)); // z = 6.0
        let actual_translucent: Vec<_> = projected.translucent.iter().map(|q| q.color).collect();
        assert_eq!(actual_translucent, expected_translucent);

        assert!(
            projected
                .top
                .windows(2)
                .all(|w| w[0].depth.total_cmp(&w[1].depth).is_le()),
            "overlay pass must be sorted far-to-near"
        );
        let mut expected_top = vec![abgr(top_far_argb)]; // z = 1.0
        expected_top.extend([abgr(top_mid_argb); 6]); // z = 4.0
        expected_top.push(abgr(top_near_argb)); // z = 7.0
        let actual_top: Vec<_> = projected.top.iter().map(|q| q.color).collect();
        assert_eq!(actual_top, expected_top);
    }

    /// `project_scene` routes opaque depth-tested, translucent depth-tested, and `always_on_top` annotations into their respective passes.
    #[test]
    fn project_scene_separates_always_on_top_from_depth_tested() {
        let m = Mat4::from_rotation_y(0.3) * Mat4::from_rotation_x(0.4);
        let lines = [
            SceneLine::new([0.0, 0.0, 1.0], [1.0, 0.0, 1.0], 0xFFFF_FFFF, 2.0),
            SceneLine::new([0.0, 0.0, 1.0], [1.0, 0.0, 1.0], 0xFFFF_FFFF, 2.0).always_on_top(true),
        ];
        let boxes = [
            SceneBox::outline([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], 0xFFFF_FFFF, 1.0),
            SceneBox::filled([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], 0x80FF_FFFF),
            SceneBox::outline([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], 0xFFFF_FFFF, 1.0)
                .always_on_top(true),
            SceneBox::filled([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], 0x80FF_FFFF).always_on_top(true),
        ];
        let projected = project_scene(Vec::new(), &lines, &boxes, m, white()).unwrap();
        assert_eq!(
            projected.opaque.len(),
            1 + 12,
            "one opaque line and one opaque outline box"
        );
        assert_eq!(
            projected.translucent.len(),
            6,
            "one translucent filled box's six faces"
        );
        assert_eq!(
            projected.top.len(),
            1 + 12 + 6,
            "the always-on-top line, outline box, and filled box"
        );
    }

    /// A translucent line whose mean depth is behind an opaque face still routes to `translucent` so opaque depth draws first.
    #[test]
    fn translucent_annotation_crossing_opaque_face_sorts_into_translucent_pass() {
        let opaque_face = quad(0.0, 0xFFFF_0000, Vec3::Z, false);
        let crossing = SceneLine::new([0.0, 0.0, 2.0], [4.0, 0.0, -6.0], 0x8000_FF00, 2.0);
        let projected =
            project_scene(vec![opaque_face], &[crossing], &[], Mat4::IDENTITY, white()).unwrap();
        assert_eq!(projected.opaque.len(), 1);
        assert_eq!(projected.translucent.len(), 1);
        assert!(projected.translucent[0].depth < projected.opaque[0].depth);
        assert_eq!(projected.translucent[0].color, abgr(0x8000_FF00));
    }

    /// Extreme finite depths (`+2e38` to `-2e38`) survive `project_scene` and normalize cleanly in `HudBatch::depth_scene_since` without NaN.
    #[test]
    fn extreme_finite_annotation_depths_normalize_without_nan() {
        let mid = quad(0.0, 0xFFFF_0000, Vec3::Z, false);
        let extreme = SceneLine::new([0.0, 0.0, 2e38], [4.0, 0.0, -2e38], 0x8000_FF00, 2.0);
        let projected = project_scene(vec![mid], &[extreme], &[], Mat4::IDENTITY, white()).unwrap();
        let mut batch = HudBatch::scratch([320, 240]);
        for face in projected.opaque {
            batch.quad_3d(face.corners, face.uv, face.color);
        }
        let translucent = batch.vertices.len();
        for face in projected.translucent {
            batch.quad_3d(face.corners, face.uv, face.color);
        }
        batch.depth_scene_since(0, translucent);
        assert!(
            batch
                .vertices
                .iter()
                .all(|v| v.depth.is_finite() && (0.0..=1.0).contains(&v.depth))
        );
        assert_eq!(batch.vertices[0].depth, 0.5);
        assert_eq!(batch.vertices[6].depth, 0.0);
        assert_eq!(batch.vertices[7].depth, 1.0);
    }

    /// Any non-finite or overflowing quad, box, or line refuses the whole scene while degenerate zero-length lines are skipped.
    #[test]
    fn project_scene_refuses_non_finite_primitives_whole() {
        let mut turned = Mat4::IDENTITY;
        turned.x_axis.x = f32::MAX;
        let overflowing = SceneLine::new([0.0, 0.0, 0.0], [f32::MAX, 0.0, 0.0], 0xFFFF_FFFF, 2.0);
        assert!(project_scene(Vec::new(), &[overflowing], &[], turned, white()).is_none());
        // An overflowing `always_on_top` line or box also refuses the whole scene.
        let overflowing_top = overflowing.always_on_top(true);
        assert!(
            project_scene(
                vec![quad(0.0, 1, Vec3::Z, false)],
                &[overflowing_top],
                &[],
                turned,
                white()
            )
            .is_none()
        );
        let overflowing_box = SceneBox::filled([0.0, 0.0, 0.0], [f32::MAX, 1.0, 1.0], 0xFFFF_FFFF)
            .always_on_top(true);
        assert!(
            project_scene(
                vec![quad(0.0, 1, Vec3::Z, false)],
                &[],
                &[overflowing_box],
                turned,
                white()
            )
            .is_none()
        );
        // Finite ends whose width extrusion overflows must refuse, not drop silently.
        let wide = SceneLine::new(
            [0.0, f32::MAX, 0.0],
            [1.0, f32::MAX, 0.0],
            0xFFFF_FFFF,
            f32::MAX,
        );
        assert!(project_scene(Vec::new(), &[wide], &[], Mat4::IDENTITY, white()).is_none());
        // A degenerate line alongside a finite one does not refuse the set.
        let point = SceneLine::new([0.0, 0.0, 0.0], [0.0, 0.0, 0.0], 0xFFFF_FFFF, 2.0);
        let finite = SceneLine::new([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 0xFFFF_FFFF, 2.0);
        let projected =
            project_scene(Vec::new(), &[point, finite], &[], Mat4::IDENTITY, white()).unwrap();
        assert_eq!(projected.opaque.len(), 1);
        assert!(projected.translucent.is_empty());
        assert!(projected.top.is_empty());
    }
}
