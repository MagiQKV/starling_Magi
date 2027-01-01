//! A living entity drawn in a mod's screen (`DrawContext::entity`): vanilla's
//! `InventoryScreen.renderEntityInInventoryFollowsMouse` and
//! `renderEntityInInventory`. The entity is drawn by the same route the world
//! draws it with (a mod's renderer for its type, else its model, then the
//! mods' layers), then seen as the inventory's player is (`draw_player_preview`):
//! the box's centre, `size` pixels a block, turned, depth-sorted, back faces
//! culled only for render types that cull them, and lit by `Lighting.ENTITY_IN_UI`.
//!
//! Nothing here runs unless a mod calls `DrawContext::entity`. The buffers and
//! the entities made for `GuiEntity::Kind` are kept per thread and reused, so a
//! screen drawing the same entity every frame makes it once and allocates
//! nothing once the buffers have grown.
use super::mob_blocks::MobView;
use super::native_block_entity_draw::{
    ADDITIVE_PASS, BlockEntityDraw, additive_pass_routed, additive_quads_during,
    count_tagged_quads, nested_draws_mark, note_left_out, record_nested_draw, release_additive,
    under_rules,
};
use super::stock_layer_mask::StockLayerMask;
use crate::game::ClientGame;
use crate::game::client_side::dragon_client::{DragonPreview, GuiDragonLook};
use crate::game::client_side::replicas::{LivePose, OwnedPose};
use glam::{DVec3, Mat4, Vec3};
use mod_api::{GuiEntity, GuiEntityError, GuiEntityLook, GuiEntityView, StockLayer};
use std::{cell::RefCell, hash::BuildHasher as _, rc::Rc, sync::Arc};
use sunrise_client::{
    hud::HudBatch, item_render::FaceNormals, mesher::Vertex, mobs::render::FrameDraw,
};
use sunrise_core::{
    geometry::Vec3 as Position,
    nbt::{Compound, JavaString, Tag},
};
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::dragon_common::Dragon;
use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
use sunrise_level::fast_hash::{FxBuild, FxHashMap};
use sunrise_sim::{
    mobs::{Mob, MobSyncedRef, MobSyncedWork, MobType, OldLiving},
    store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        key::EntityKey,
    },
};

/// How many entities made for `GuiEntity::Kind` are kept: a mob page shows a
/// few at once, and a learner's four models.
const KEPT: usize = 8;

/// The dragon lives outside the mob list and draws through `EnderDragonRenderer`.
const DRAGON: &str = "minecraft:ender_dragon";
/// `EntityTypes.ENDER_DRAGON`'s height, by which the box centres it.
const DRAGON_HEIGHT: f32 = 8.0;

/// An entity made for the screen from a type and its data.
struct Made {
    kind: String,
    data: Compound,
    base: EntityBase,
    mob: Mob,
    synced: MobSyncedWork,
}

/// A face of the entity as seen: its depth, corners, UVs, ABGR colour and emission ordinal.
type SeenQuad = (f32, [[f32; 3]; 4], [[f32; 2]; 4], u32, usize);

#[derive(Default)]
struct Scratch {
    made: Vec<Made>,
    verts: Vec<Vertex>,
    eyes: Vec<Vertex>,
    quads: Vec<SeenQuad>,
    eye_quads: Vec<SeenQuad>,
}

/// An entity a world draw (`BlockEntityDrawContext::entity`) made for `GuiEntity::Kind`. It is
/// shared, so the draw holding it keeps it when a nested draw sweeps the kept ones.
struct WorldMade {
    ty: Arc<MobType>,
    data: Compound,
    used: std::time::Instant,
    mob: Rc<RefCell<(EntityBase, Mob, MobSyncedWork)>>,
}

/// The world draw's cache, keyed by type and NBT. The clock keeps advancing while
/// gameplay is frozen, and the count bound also covers rapid misses between sweeps.
#[derive(Default)]
struct WorldMadeEntities {
    by_kind: FxHashMap<String, FxHashMap<u64, Vec<WorldMade>>>,
    swept: Option<std::time::Instant>,
    count: usize,
}

impl WorldMadeEntities {
    const MAX_ENTRIES: usize = 256;
    const MAX_AGE: std::time::Duration = std::time::Duration::from_secs(5);

    fn sweep(&mut self, now: std::time::Instant) {
        if self
            .swept
            .is_some_and(|last| now.duration_since(last) < Self::MAX_AGE)
        {
            return;
        }
        self.swept = Some(now);
        self.count = 0;
        self.by_kind.retain(|_, by_data| {
            by_data.retain(|_, kept| {
                kept.retain(|m| now.duration_since(m.used) < Self::MAX_AGE);
                self.count += kept.len();
                !kept.is_empty()
            });
            !by_data.is_empty()
        });
    }
}

pub(in crate::game) fn clear_world_entity_previews() {
    WORLD.with_borrow_mut(|world| *world = WorldMadeEntities::default());
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::default();
    static WORLD: RefCell<WorldMadeEntities> = RefCell::default();
    /// The types of the entities world draws on this thread are drawing, outermost first: an
    /// entity of a type already being drawn (by id, so a type a resource reload replaced still
    /// matches) is refused, so nesting is bounded by the types.
    static DRAWING: RefCell<Vec<Arc<MobType>>> = const { RefCell::new(Vec::new()) };
    /// The dragon's eyes and death rays a world draw adds after its body.
    static DRAGON_ADDED: RefCell<Vec<Vertex>> = const { RefCell::new(Vec::new()) };
}

/// An entity of type `ty` is being drawn by a world draw until this is dropped, even if a
/// renderer panics. `None` when one of that type already is: the draw is refused.
struct Drawing;

impl Drawing {
    fn enter(ty: &Arc<MobType>) -> Option<Self> {
        DRAWING.with_borrow_mut(|drawing| {
            if drawing.iter().any(|drawn| drawn.id == ty.id) {
                return None;
            }
            drawing.push(ty.clone());
            Some(Self)
        })
    }
}

impl Drop for Drawing {
    fn drop(&mut self) {
        DRAWING.with_borrow_mut(|drawing| {
            drawing.pop();
        });
    }
}

/// How a geometry run is lit, packed as a draw's light, and whether it is drawn in the world
/// (`BlockEntityDrawContext::entity`) or in a screen (`DrawContext::entity`, a scene).
#[derive(Clone, Copy)]
struct Lit {
    light: u32,
    in_world: bool,
}

#[cfg(any(test, feature = "test-support"))]
pub fn test_cached_entity_count() -> usize {
    SCRATCH.with_borrow(|scratch| scratch.made.len())
}

/// Full bright, as `renderEntityInInventory` draws (`LightTexture.FULL_BRIGHT`).
const FULL_BRIGHT: u32 = 240 | 240 << 8;

/// The turn `look` gives an entity standing in the box centred at `centre`:
/// its body yaw, head yaw and head pitch (degrees, as the mob keeps them), and
/// the pitch the whole entity is tilted by (`cameraOrientation`).
fn turn(look: GuiEntityLook, centre: [f32; 2]) -> (f32, f32, f32, f32) {
    match look {
        GuiEntityLook::At([x, y]) => {
            let x_angle = sunrise_core::jmath::atan(f64::from((centre[0] - x) / 40.0)) as f32;
            let y_angle = sunrise_core::jmath::atan(f64::from((centre[1] - y) / 40.0)) as f32;
            let body = 180.0 + x_angle * 20.0;
            (body, body + x_angle * 20.0, -y_angle * 20.0, y_angle * 20.0)
        }
        GuiEntityLook::Turned { yaw, pitch } => (180.0 + yaw, 180.0 + yaw, pitch, 0.0),
        // A look a later API adds is drawn facing the viewer until the game knows it.
        _ => (180.0, 180.0, 0.0, 0.0),
    }
}

/// The pose of a screen copy no replica backs: at the origin, facing zero.
fn drawn_pose(mob: &Mob) -> OwnedPose {
    OwnedPose {
        pos: Position::ZERO,
        old_pos: Position::ZERO,
        yaw: 0.0,
        old_yaw: 0.0,
        pitch: 0.0,
        old_pitch: 0.0,
        head_yaw: 0.0,
        old_head_yaw: 0.0,
        eye_height: mob.eye_height() as f32,
        kind: mob.kind.type_key,
    }
}

/// The base of a screen copy no replica backs: at the origin, facing zero, as `drawn_pose`.
fn drawn_base(mob: &Mob, id: u32) -> Result<EntityBase, GuiEntityError> {
    let id = mod_api::EntityId::new(id).ok_or(GuiEntityError::NoEntity)?;
    Ok(EntityBase::new(
        id,
        mob.kind.type_key,
        Default::default(),
        Position::ZERO,
        DEFAULT_MAX_AIR,
    ))
}

/// `at` held still for the screen with the turn `turn` gives it: its old position is its position.
fn still_pose(at: OwnedPose, (_, head, _, _): (f32, f32, f32, f32)) -> OwnedPose {
    OwnedPose {
        old_pos: at.pos,
        head_yaw: head,
        old_head_yaw: head,
        ..at
    }
}

/// `mob` and its `base` turned for the screen by the turn `turn` gives it.
fn turn_mob(mob: &mut Mob, base: &mut EntityBase, (body, head, pitch, _): (f32, f32, f32, f32)) {
    mob.body_yaw = body;
    mob.head_yaw = head;
    base.pitch = pitch;
    // `extractEntityInInventory` divides the size by the entity's scale.
    mob.extra.model_scale = 0.0;
}

/// The screen copy's own previous-tick pose: held still at `base`, already turned by `turn`.
fn still_old(base: &EntityBase, (body, head, pitch, _): (f32, f32, f32, f32)) -> OldLiving {
    OldLiving {
        pos: base.position(),
        yaw: base.yaw,
        pitch,
        head_yaw: head,
        body_yaw: body,
    }
}

fn posed_vertex(mut v: Vertex, pose: Mat4, normals: &FaceNormals) -> Vertex {
    v.pos = pose.transform_point3(Vec3::from_array(v.pos)).to_array();
    let [x, y, z, w] = v.normal;
    if [x, y, z] != [0; 3] {
        let n = normals
            .transform(Vec3::new(f32::from(x), f32::from(y), f32::from(z)))
            .to_array()
            .map(|c| (c.clamp(-1.0, 1.0) * 127.0) as i8);
        v.normal = [n[0], n[1], n[2], w];
    }
    v
}

/// `EnderDragonRenderer` turns by `-yRot` where a living renderer turns by `180 - yBodyRot`.
fn dragon_look((body, head, pitch, _): (f32, f32, f32, f32)) -> GuiDragonLook {
    GuiDragonLook {
        body_yaw: body - 180.0,
        head_yaw: head - body,
        head_pitch: pitch,
    }
}

fn dragon_preview_from_data(data: &Compound) -> Result<DragonPreview, GuiEntityError> {
    let named = JavaString::from(DRAGON);
    if data
        .get(&JavaString::from("id"))
        .is_some_and(|id| !matches!(id, Tag::String(s) if *s == named))
    {
        return Err(GuiEntityError::BadData);
    }
    Ok(DragonPreview::from_nbt(data))
}

impl ClientGame<'_> {
    /// `DrawContext::entity` on a screen's `batch`.
    pub fn native_draw_entity(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
        entity: &GuiEntity,
        view: GuiEntityView,
    ) -> Result<(), GuiEntityError> {
        self.native_draw_entity_clipped(lp, batch, entity, view, view.rect)
    }

    /// [`Self::native_draw_entity`] with its own depth pass cut at `clip` (`[x0, y0, x1, y1]`,
    /// screen GUI pixels) in place of `view.rect`: a `GuiCanvas` poses the vertices afterwards,
    /// so it passes the posed box's bounds.
    pub(in crate::game) fn native_draw_entity_clipped(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
        entity: &GuiEntity,
        view: GuiEntityView,
        clip: [f32; 4],
    ) -> Result<(), GuiEntityError> {
        // A client's call: a logical server (the integrated server thread too) has no screen.
        if self.common.is_logical_server() {
            return Err(GuiEntityError::Unavailable);
        }
        if !view.is_drawable() {
            return Err(GuiEntityError::BadView);
        }
        let mut scratch = SCRATCH.with_borrow_mut(std::mem::take);
        let result = self.draw_entity_with(lp, batch, entity, view, clip, &mut scratch);
        SCRATCH.with_borrow_mut(|kept| *kept = scratch);
        result
    }

    fn draw_entity_with(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
        entity: &GuiEntity,
        view: GuiEntityView,
        clip: [f32; 4],
        scratch: &mut Scratch,
    ) -> Result<(), GuiEntityError> {
        let rect = view.rect;
        let centre = [(rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0];
        // Finite view values can still overflow once combined: refused before any vertex.
        if !centre.iter().all(|v| v.is_finite()) {
            return Err(GuiEntityError::BadView);
        }
        let turned = turn(view.look, centre);
        scratch.verts.clear();
        scratch.eyes.clear();
        let height = match entity {
            GuiEntity::Kind { kind, data } if kind.as_str() == DRAGON => {
                let preview = dragon_preview_from_data(data)?;
                self.gui_dragon_geometry(
                    lp,
                    preview,
                    dragon_look(turned),
                    &mut scratch.verts,
                    &mut scratch.eyes,
                );
                DRAGON_HEIGHT
            }
            GuiEntity::Kind { kind, data } => {
                let at = self.made_entity(&mut scratch.made, kind, data)?;
                let made = &mut scratch.made[at];
                turn_mob(&mut made.mob, &mut made.base, turned);
                let owned = still_pose(drawn_pose(&made.mob), turned);
                let old = still_old(&made.base, turned);
                self.gui_entity_geometry(
                    lp,
                    &made.mob,
                    &made.base,
                    old,
                    made.synced.read(),
                    u32::MAX,
                    &owned,
                    &mut scratch.verts,
                );
                made.mob.height()
            }
            GuiEntity::Existing(handle) => match self.native_entity_read_target(lp, *handle) {
                Some(Target::Dragon(id)) => {
                    let key = mod_api::EntityId::new(id)
                        .and_then(|wire| self.client.replicas.key_by_wire(wire))
                        .ok_or(GuiEntityError::NoEntity)?;
                    let dragon = lp
                        .common
                        .lv
                        .bodies
                        .dragons
                        .get(key)
                        .ok_or(GuiEntityError::NoEntity)?;
                    self.gui_dragon_geometry(
                        lp,
                        DragonPreview::from_dragon(dragon),
                        dragon_look(turned),
                        &mut scratch.verts,
                        &mut scratch.eyes,
                    );
                    DRAGON_HEIGHT
                }
                Some(target) => {
                    let (mut base, mut existing, synced, wire, base_pose) =
                        self.existing_gui_mob(lp, target)?;
                    turn_mob(&mut existing, &mut base, turned);
                    let owned = still_pose(base_pose, turned);
                    let old = still_old(&base, turned);
                    self.gui_entity_geometry(
                        lp,
                        &existing,
                        &base,
                        old,
                        synced.read(),
                        wire,
                        &owned,
                        &mut scratch.verts,
                    );
                    existing.height()
                }
                None => return Err(GuiEntityError::NoEntity),
            },
            // An entity a later API adds is one this game can't name.
            _ => return Err(GuiEntityError::UnknownType),
        };
        // PictureInPictureRenderer: the box centre, (size, size, -size); then
        // the translation and Rz(pi) * Rx(the look's pitch).
        let gui = Mat4::from_translation(Vec3::new(centre[0], centre[1], 0.0))
            * Mat4::from_scale(Vec3::new(view.size, view.size, -view.size))
            * Mat4::from_translation(Vec3::new(0.0, height / 2.0 + view.offset_y, 0.0))
            * Mat4::from_rotation_z(std::f32::consts::PI)
            * Mat4::from_rotation_x(turned.3 * sunrise_core::geometry::trig::DEG_TO_RAD);
        if !gui.is_finite() {
            return Err(GuiEntityError::BadView);
        }
        seen_quads::<true>(&scratch.verts, gui, &mut scratch.quads);
        seen_quads::<false>(&scratch.eyes, gui, &mut scratch.eye_quads);
        let placed = |q: &SeenQuad| q.0.is_finite() && q.1.iter().flatten().all(|v| v.is_finite());
        if !scratch.quads.iter().all(placed) || !scratch.eye_quads.iter().all(placed) {
            return Err(GuiEntityError::BadView);
        }
        let start = batch.vertices.len();
        for &(_, p, uv, color, _) in &scratch.quads {
            batch.quad_3d(p, uv, color);
        }
        let additive = batch.vertices.len();
        for &(_, p, uv, color, _) in &scratch.eye_quads {
            batch.quad_3d(p, uv, color);
        }
        batch.depth_glint_since(start, additive, clip);
        Ok(())
    }

    /// `BlockEntityDrawContext::entity`: `entity` drawn through its type's renderer under
    /// `draw`'s pose (`SpawnerRenderer.submitEntityInSpawner`), its feet at the pose's origin,
    /// facing `+z`, lit by `draw`'s fixed light at the frame's partial tick, with no overlay; the
    /// dragon through `EnderDragonRenderer`, its eyes and death rays in the additive pass.
    ///
    /// It draws into `draw`'s vertices by `draw`'s rules: the renderers and layers it dispatches
    /// get draws that keep its batch budget and, in a hand, its refusal of dynamic-texture
    /// quads. With no room left in the batch it returns `Ok` before anything is looked up, made
    /// or drawn. An entity of a type already being drawn on this thread (its renderer or a layer
    /// drawing one again, directly or through other entities) is refused, so there is at most
    /// one level per living type below the first entity. The dragon is refused where no
    /// additive pass follows (a hand, a screen, a scene).
    #[inline(always)]
    pub(in crate::game) fn native_draw_world_entity(
        &self,
        lp: &crate::game::ClientTurn,
        draw: &mut BlockEntityDraw<'_>,
        entity: &GuiEntity,
    ) -> Result<(), GuiEntityError> {
        // A client's call: a logical server (the integrated server thread too) draws nothing.
        if self.common.is_logical_server() {
            return Err(GuiEntityError::Unavailable);
        }
        // A full batch leaves the rest of every draw out: no work for what can't be drawn.
        let room = draw.quad_scope().remaining_quads();
        if room == 0 {
            return Ok(());
        }
        let rules = draw.submit_rules();
        // `RenderTypes.eyes` and `dragonRays` draw in the frame's additive pass, which only the
        // world frame's entity pass moves this draw's quads to.
        let additive = additive_pass_routed() && !rules.first_person();
        let light = draw.light();
        let start = draw.vertices_len();
        // Drawn straight into the draw's vertices, so the budget counts what it holds, and
        // posed after: the geometry is made around the entity's feet.
        let mut out = std::mem::take(draw.vertices_mut());
        let mut added = 0;
        let mark = nested_draws_mark();
        // A dragon drawn by a renderer this draw dispatched adds to the additive pass too.
        let (drawn, nested) = additive_quads_during(|| {
            under_rules(rules, || {
                let view = draw.view();
                let lit = (light, additive);
                self.world_entity_geometry(lp, entity, view, lit, room, &mut out, &mut added)
            })
        });
        *draw.vertices_mut() = out;
        drawn?;
        let pose = draw.pose();
        let normals = FaceNormals::new(pose);
        for v in &mut draw.vertices_mut()[start..] {
            *v = posed_vertex(*v, pose, &normals);
        }
        // The run is made whole: what passed the batch, or a pose that is not finite made not
        // finite, is left out, as every draw's is.
        draw.quad_scope().retain_valid_since(start);
        if added + nested > 0 {
            // What is left of the additive quads (a pose that is not finite drops them all):
            // the nested draws' reservation is replaced by one for exactly these.
            release_additive(nested);
            let mut present = count_tagged_quads(&draw.vertices_mut()[start..]);
            // Until the frame moves them, the batch holds the additive quads twice: a dragon
            // with no room for both is left out whole.
            let quads = (draw.vertices_len() - start) / 4;
            if quads + present > room {
                draw.vertices_mut().truncate(start);
                present = 0;
                note_left_out();
            }
            if present > 0 {
                draw.begin_additive_pass(present);
            }
        }
        // Recorded after its own trims, as one range over the draws nested in it.
        record_nested_draw(mark, start, draw.vertices_len());
        Ok(())
    }

    /// `entity`'s geometry around its feet, at the origin facing `+z`, seen in `view` and lit by
    /// `light`, added to `out`; the dragon's eyes and rays tagged for the additive pass (their
    /// quads counted in `added`) where `additive`, else the dragon refused. A dragon that cannot
    /// fit in `room` quads is left out before any of it is made. Refused with nothing added.
    #[inline(always)]
    fn world_entity_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        entity: &GuiEntity,
        view: &mod_api::WorldRenderView<'_>,
        (light, additive): (u32, bool),
        room: usize,
        out: &mut Vec<Vertex>,
        added: &mut usize,
    ) -> Result<(), GuiEntityError> {
        let partial = view.partial_tick;
        match entity {
            // The dragon lives outside the mob list and draws through `EnderDragonRenderer`,
            // its `yRot` 0 as the display entity's.
            GuiEntity::Kind { kind, data } if kind.as_str() == DRAGON => {
                let preview = dragon_preview_from_data(data)?;
                if !additive {
                    return Err(GuiEntityError::Unavailable);
                }
                *added = self.world_dragon_geometry(lp, preview, None, (partial, light), room, out);
            }
            GuiEntity::Kind { kind, data } => {
                let types = self.common.res.mob_types();
                let ty = types.get(kind).ok_or(GuiEntityError::UnknownType)?;
                let Some(_drawing) = Drawing::enter(ty) else {
                    return Err(GuiEntityError::Nested);
                };
                let made = self.world_made_entity(kind, ty, data)?;
                let mut made = made.borrow_mut();
                let (base, mob, synced) = &mut *made;
                self.world_mob_geometry(lp, base, mob, synced, u32::MAX, view, light, out);
            }
            GuiEntity::Existing(handle) => match self.native_entity_read_target(lp, *handle) {
                Some(Target::Dragon(id)) => {
                    let key = mod_api::EntityId::new(id)
                        .and_then(|wire| self.client.replicas.key_by_wire(wire))
                        .ok_or(GuiEntityError::NoEntity)?;
                    let dragon = lp
                        .common
                        .lv
                        .bodies
                        .dragons
                        .get(key)
                        .ok_or(GuiEntityError::NoEntity)?;
                    if !additive {
                        return Err(GuiEntityError::Unavailable);
                    }
                    let preview = DragonPreview::from_dragon(dragon);
                    *added = self.world_dragon_geometry(
                        lp,
                        preview,
                        Some((key, dragon)),
                        (partial, light),
                        room,
                        out,
                    );
                }
                Some(target) => {
                    let (mut base, mut mob, mut synced, wire, _) =
                        self.existing_gui_mob(lp, target)?;
                    let Some(_drawing) = Drawing::enter(&mob.kind) else {
                        return Err(GuiEntityError::Nested);
                    };
                    // A copy posed standing nowhere, as vanilla extracts one render state per
                    // draw (`createRenderState`).
                    self.world_mob_geometry(
                        lp,
                        &mut base,
                        &mut mob,
                        &mut synced,
                        wire,
                        view,
                        light,
                        out,
                    );
                }
                None => return Err(GuiEntityError::NoEntity),
            },
            // An entity a later API adds is one this game can't name.
            _ => return Err(GuiEntityError::UnknownType),
        }
        Ok(())
    }

    /// A living `mob`'s world draw: as the world draws it. `mob` stands still
    /// at the origin, so it takes no overlay (no hurt or dying red, no swelling creeper's
    /// flash, on its body and on the blocks it wears or carries).
    #[inline(always)]
    fn world_mob_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        base: &mut EntityBase,
        mob: &mut Mob,
        synced: &mut MobSyncedWork,
        wire: u32,
        view: &mod_api::WorldRenderView<'_>,
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        mob.extra.no_overlay = true;
        mob.body_yaw = 0.0;
        mob.head_yaw = 0.0;
        *base = base.with_position(Position::ZERO);
        base.yaw = 0.0;
        base.pitch = 0.0;
        let position = base.position();
        let pose = OwnedPose {
            pos: position,
            old_pos: position,
            ..drawn_pose(mob)
        };
        let old = LivePose::new(position, 0.0, 0.0).old_living();
        let camera = DVec3::new(position.x, position.y, position.z);
        self.mob_geometry_lit(
            lp,
            mob,
            base,
            old,
            synced.read(),
            wire,
            &pose,
            view.partial_tick,
            camera,
            Some(view),
            Lit {
                light,
                in_world: true,
            },
            out,
        );
    }

    /// The dragon's world draw (`posed_dragon_geometry`): its body into `out`, then its eyes and
    /// death rays tagged [`ADDITIVE_PASS`]. The number of quads tagged. The batch holds the
    /// tagged quads twice until the frame moves them, so a dragon whose body and its additive
    /// quads twice (`posed_dragon_quads`) pass `room` is left out before any of it is made.
    #[inline(always)]
    fn world_dragon_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        preview: DragonPreview,
        existing: Option<(EntityKey, &Dragon)>,
        (partial, light): (f32, u32),
        room: usize,
        out: &mut Vec<Vertex>,
    ) -> usize {
        let (body, additive) = self.posed_dragon_quads(lp, &preview, existing, f64::from(partial));
        if body.saturating_add(additive.saturating_mul(2)) > room {
            note_left_out();
            return 0;
        }
        DRAGON_ADDED.with_borrow_mut(|added| {
            added.clear();
            self.posed_dragon_geometry(
                lp,
                preview,
                existing,
                f64::from(partial),
                light,
                out,
                added,
            );
            out.extend(added.iter().map(|v| Vertex {
                layer: v.layer | ADDITIVE_PASS,
                ..*v
            }));
            added.len() / 4
        })
    }

    /// The entity of `kind` (type `ty`) loaded from `data` a world draw keeps, made now when none
    /// is kept (or its type was replaced by a resource reload), marked drawn now (real time,
    /// which runs while ticks are frozen).
    /// One hash of `data`, then a compare with the kept entities of the same kind and hash.
    fn world_made_entity(
        &self,
        kind: &str,
        ty: &Arc<MobType>,
        data: &Compound,
    ) -> Result<Rc<RefCell<(EntityBase, Mob, MobSyncedWork)>>, GuiEntityError> {
        let now = std::time::Instant::now();
        let hash = FxBuild::default().hash_one(data);
        let kept = WORLD.with_borrow_mut(|world| {
            world.sweep(now);
            let made = world
                .by_kind
                .get_mut(kind)?
                .get_mut(&hash)?
                .iter_mut()
                .find(|m| m.data == *data && Arc::ptr_eq(&m.ty, ty))?;
            made.used = now;
            Some(made.mob.clone())
        });
        if let Some(mob) = kept {
            return Ok(mob);
        }
        let mob = Rc::new(RefCell::new(self.new_gui_entity(kind, data)?));
        WORLD.with_borrow_mut(|world| {
            if world.count == WorldMadeEntities::MAX_ENTRIES {
                world.by_kind.clear();
                world.count = 0;
            }
            let kept = world
                .by_kind
                .entry(kind.to_owned())
                .or_default()
                .entry(hash)
                .or_default();
            // A type a resource reload replaced leaves its entities behind.
            let old_len = kept.len();
            kept.retain(|m| Arc::ptr_eq(&m.ty, ty));
            world.count -= old_len - kept.len();
            kept.push(WorldMade {
                ty: ty.clone(),
                data: data.clone(),
                used: now,
                mob: mob.clone(),
            });
            world.count += 1;
        });
        Ok(mob)
    }

    /// The index in `made` of the entity of `kind` loaded from `data`, made
    /// now when it isn't kept (or its type was replaced by a resource reload).
    fn made_entity(
        &self,
        made: &mut Vec<Made>,
        kind: &str,
        data: &Compound,
    ) -> Result<usize, GuiEntityError> {
        let types = self.common.res.mob_types();
        let ty = types.get(kind).ok_or(GuiEntityError::UnknownType)?;
        let same = |m: &Made| m.kind == kind && m.data == *data && Arc::ptr_eq(&m.mob.kind, ty);
        if let Some(at) = made.iter().position(same) {
            return Ok(at);
        }
        let (base, mob, synced) = self.new_gui_entity(kind, data)?;
        if made.len() == KEPT {
            made.remove(0);
        }
        made.push(Made {
            kind: kind.into(),
            data: data.clone(),
            base,
            mob,
            synced,
        });
        Ok(made.len() - 1)
    }

    /// `entity` prepared for drawing, as `DrawContext::entity` prepares it (a screen scene's
    /// entities too): a new entity of a type made for drawing only, or a copy of the
    /// client's entity as it is this frame. Refused by the same named causes.
    pub(in crate::game::client_side) fn prepare_gui_entity(
        &self,
        lp: &crate::game::ClientTurn,
        entity: &GuiEntity,
    ) -> Result<(EntityBase, Mob, MobSyncedWork), GuiEntityError> {
        match entity {
            GuiEntity::Kind { kind, data } => self.new_gui_entity(kind, data),
            GuiEntity::Existing(handle) => self.existing_gui_entity(lp, *handle),
            // An entity a later API adds is one this game can't name.
            _ => Err(GuiEntityError::UnknownType),
        }
    }

    /// One copy of the client's entity `handle`, as vanilla's `createRenderState` makes one a
    /// frame.
    fn existing_gui_entity(
        &self,
        lp: &crate::game::ClientTurn,
        handle: mod_api::EntityRef,
    ) -> Result<(EntityBase, Mob, MobSyncedWork), GuiEntityError> {
        let target = self
            .native_entity_read_target(lp, handle)
            .ok_or(GuiEntityError::NoEntity)?;
        self.existing_gui_mob(lp, target)
            .map(|(base, mob, synced, _, _)| (base, mob, synced))
    }

    /// The copy of `target` drawn on a screen, with its base, synced slots, wire id and the pose it is drawn at.
    #[inline(always)]
    fn existing_gui_mob(
        &self,
        lp: &crate::game::ClientTurn,
        target: Target,
    ) -> Result<(EntityBase, Mob, MobSyncedWork, u32, OwnedPose), GuiEntityError> {
        match target {
            Target::Mob(id) => {
                let key = mod_api::EntityId::new(id)
                    .and_then(|wire| self.client.replicas.key_by_wire(wire))
                    .ok_or(GuiEntityError::NoEntity)?;
                let mob = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .get(key)
                    .ok_or(GuiEntityError::NoEntity)?;
                let base = *self
                    .client
                    .replica_store
                    .base(key)
                    .ok_or(GuiEntityError::NoEntity)?;
                if base.is_removed() {
                    return Err(GuiEntityError::NoEntity);
                }
                let pose = self
                    .replica_owned_pose(key, mob)
                    .ok_or(GuiEntityError::NoEntity)?;
                let store = &self.client.replica_store;
                let synced = MobSyncedWork::lend(
                    &base,
                    store.cold(key).ok_or(GuiEntityError::NoEntity)?,
                    store.body(key).ok_or(GuiEntityError::NoEntity)?,
                )
                .ok_or(GuiEntityError::NoEntity)?;
                Ok((base, mob.clone(), synced, id, pose))
            }
            Target::Player => {
                let model = self
                    .client
                    .player_model
                    .as_ref()
                    .ok_or(GuiEntityError::NoEntity)?;
                let mob = self.with_player_equipment(lp, model);
                let id = self.own_entity_id(lp) as u32;
                let base = drawn_base(&mob, id)?;
                // A screen copy is drawn about its own origin, so the origin is its pose.
                let pose = drawn_pose(&mob);
                let synced = self
                    .client
                    .player_model_synced
                    .as_ref()
                    .ok_or(GuiEntityError::NoEntity)?
                    .clone();
                Ok((base, mob, synced, id, pose))
            }
            _ => Err(GuiEntityError::NoEntity),
        }
    }

    /// A copy of the local player's model wearing and holding what the player does. The model
    /// carries no equipment of its own (the inventory's preview draws it from the player's
    /// slots), so without this a screen's copy drew bare-handed and unarmoured, where
    /// `EntityRenderDispatcher.render` gives it `HumanoidArmorLayer` and `ItemInHandLayer`
    /// (#7422).
    fn with_player_equipment(&self, lp: &crate::game::ClientTurn, model: &Mob) -> Mob {
        let mut copy = model.clone();
        use sunrise_items::equipment::{CHEST, FEET, HEAD, LEGS, MAINHAND, OFFHAND};
        // The player's armour slots run head, chest, legs, feet.
        let [head, chest, legs, feet] = &lp.common.pl.armor;
        for (slot, stack) in [
            (MAINHAND, self.common.held(&lp.common)),
            (OFFHAND, lp.common.pl.offhand.as_ref()),
            (FEET, feet.as_ref()),
            (LEGS, legs.as_ref()),
            (CHEST, chest.as_ref()),
            (HEAD, head.as_ref()),
        ] {
            copy.set_equipment_stack(slot, stack.cloned());
        }
        copy
    }

    /// A new entity of living type `kind` loaded from `data`, made for drawing only.
    fn new_gui_entity(
        &self,
        kind: &str,
        data: &Compound,
    ) -> Result<(EntityBase, Mob, MobSyncedWork), GuiEntityError> {
        let types = self.common.res.mob_types();
        let ty = types.get(kind).ok_or(GuiEntityError::UnknownType)?;
        if data.is_empty() {
            // Built for drawing only, as a client's copy of a server's mob: no mod part's
            // `register_goals` or behaviour registration runs for a screen's entity.
            let mob = Mob::remote_with_random(
                ty.clone(),
                0.0,
                sunrise_sim::mobs::entity_random(u32::MAX, Position::ZERO),
            );
            let base = drawn_base(&mob, u32::MAX)?;
            let synced = MobSyncedWork::for_mob(&mob, Some(self.common.res.variants()));
            Ok((base, mob, synced))
        } else {
            let named = JavaString::from(kind);
            if data
                .get(&JavaString::from("id"))
                .is_some_and(|id| !matches!(id, Tag::String(s) if *s == named))
            {
                return Err(GuiEntityError::BadData);
            }
            let mut tag = data.clone();
            tag.insert("id".into(), Tag::String(named));
            tag.remove(&JavaString::from("Pos"));
            sunrise_sim::entity_nbt::mob_from_nbt_remote(
                &Tag::Compound(tag),
                types,
                u32::MAX,
                Some(self.common.pack.assets.registry),
            )
            .filter(|(_, m, _)| Arc::ptr_eq(&m.kind, ty))
            .ok_or(GuiEntityError::BadData)
        }
    }

    /// `mob`'s geometry around its feet, as the world draws it: a mod's
    /// renderer for its type in place of its model, else the model; then the
    /// mods' layers. Full bright, seen from its own position.
    pub fn gui_entity_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        mob: &Mob,
        base: &EntityBase,
        old: OldLiving,
        synced: MobSyncedRef<'_>,
        wire: u32,
        pose: &OwnedPose,
        out: &mut Vec<Vertex>,
    ) {
        let p = pose.pos;
        let origin = DVec3::new(p.x, p.y, p.z);
        let camera = mod_api::Camera {
            position: origin.to_array(),
            eye_height: 0.0,
            partial_tick: 1.0,
            yaw: 0.0,
            pitch: 0.0,
            roll: 0.0,
            fov_degrees: 0.0,
            near: 0.0,
            far: 0.0,
            view: Mat4::IDENTITY.to_cols_array(),
            projection: Mat4::IDENTITY.to_cols_array(),
            dimension: String::new(),
        };
        let view = mod_api::WorldRenderView::new(
            &camera,
            None,
            1.0,
            self.level_data.game_time,
            self.animation_time(),
            false,
            &[],
        );
        self.gui_entity_geometry_at(
            lp,
            mob,
            base,
            old,
            synced,
            wire,
            pose,
            1.0,
            origin,
            Some(&view),
            out,
        );
    }

    /// `gui_entity_geometry` at `partial` into the tick, around `camera`: what a screen
    /// scene's entities submit, in the scene's own coordinates.
    pub(in crate::game::client_side) fn gui_entity_geometry_at(
        &self,
        lp: &crate::game::ClientTurn,
        mob: &Mob,
        base: &EntityBase,
        old: OldLiving,
        synced: MobSyncedRef<'_>,
        wire: u32,
        pose: &OwnedPose,
        partial: f32,
        camera: DVec3,
        explicit_view: Option<&mod_api::WorldRenderView<'_>>,
        out: &mut Vec<Vertex>,
    ) {
        self.mob_geometry_lit(
            lp,
            mob,
            base,
            old,
            synced,
            wire,
            pose,
            partial,
            camera,
            explicit_view,
            Lit {
                light: FULL_BRIGHT,
                in_world: false,
            },
            out,
        );
    }

    fn mob_geometry_lit(
        &self,
        lp: &crate::game::ClientTurn,
        mob: &Mob,
        base: &EntityBase,
        old: OldLiving,
        synced: MobSyncedRef<'_>,
        wire: u32,
        pose: &OwnedPose,
        partial: f32,
        camera: DVec3,
        explicit_view: Option<&mod_api::WorldRenderView<'_>>,
        Lit { light, in_world }: Lit,
        out: &mut Vec<Vertex>,
    ) {
        let is_player = &*mob.kind.id == "minecraft:player";
        // A detached copy has no frame column: its own offset, sampled once for the whole draw.
        let offset = sunrise_client::mobs::render::sample_render_offset(mob, base, partial);
        let resolved = self.entity_layers(mob);
        let added = resolved.layers;
        let view_camera = explicit_view.map_or(camera, |v| DVec3::from(v.camera.position));
        // Extract once per preview whenever a replacement renderer, added layer, or matching
        // render-state modifier is active.
        let extracted = (super::native_entity_renderers::living_renderer(mob).is_some()
            || added.is_some()
            || super::native_render_state_modifiers::has_living_render_state_modifiers(mob))
        .then(|| {
            self.extract_living_render_state(
                lp,
                mob,
                base,
                old,
                synced,
                wire,
                pose,
                partial,
                view_camera,
                false,
            )
        });
        // A mod's renderer for the type draws in place of the model only: the mods' layers
        // still follow, as in the world.
        let modded = self.mod_living_renderer_geometry_with_state(
            lp,
            mob,
            base,
            old,
            synced,
            wire,
            pose,
            partial,
            camera,
            explicit_view,
            light,
            false,
            extracted.as_ref(),
            out,
        );
        let hidden = if modded {
            StockLayerMask::EMPTY
        } else {
            resolved.hidden
        };
        let mut frame_draw = FrameDraw::new(!modded && added.is_some());
        let atlas = &self.client.gui.atlas;
        let lookup = |name: &str| atlas.sprites.get(name).map(|r| [r.u0, r.v0, r.u1, r.v1]);
        if in_world
            && !modded
            && mob.species() == sunrise_sim::mobs::Species::SulfurCube
            && !synced.invisible()
        {
            let transform = sunrise_client::mobs::render::base_transform(
                mob,
                base,
                old,
                synced,
                sunrise_client::mobs::render::Riding::default(),
                partial,
                camera,
                offset,
            );
            self.sulfur_cube_body_geometry(mob, synced, partial, transform, light, out);
        }
        // PlayerRenderer's HumanoidArmorLayer, as in the world: the armour the copy wears.
        let armor = if is_player && !modded {
            self.worn_armor_layers(lp, mob, hidden)
        } else {
            Vec::new()
        };
        // A screen's entity: custom entity model animations see is_in_gui = 1.
        let mut render = || {
            if modded {
                return;
            }
            let data = super::humanoid_setup_anim::HiddenLayersData {
                game: self,
                hidden_layers: hidden,
                lp: &*lp,
                offset,
            };
            sunrise_client::mobs::render::render_with_frame(
                mob,
                base,
                old,
                synced,
                partial,
                camera,
                &lookup,
                light,
                &data,
                &armor,
                &mut frame_draw,
                out,
            );
            // ItemInHandLayer and CustomHeadLayer: what a screen's player holds and wears on its
            // head, full bright. In the world `mob_block_geometry` draws them, by the draw's light.
            if is_player && !in_world {
                let view = MobView {
                    camera,
                    alpha: f64::from(partial),
                    light,
                };
                self.held_item_geometry(
                    lp, wire, pose, mob, base, old, synced, view, offset, in_world, hidden, None,
                    out,
                );
                if !hidden.contains(StockLayer::CustomHead) {
                    self.head_item_geometry(
                        lp,
                        wire,
                        pose,
                        mob,
                        base,
                        old,
                        synced,
                        camera,
                        offset,
                        f64::from(partial),
                        light,
                        in_world,
                        out,
                    );
                }
            }
        };
        if in_world {
            render();
        } else {
            sunrise_client::mobs::cem_anim::in_gui(render);
        }
        if in_world && !modded && sunrise_client::mobs::render::layers_shown(mob) {
            let view = MobView {
                camera,
                alpha: f64::from(partial),
                light,
            };
            self.mob_block_geometry_at(
                lp, wire, pose, mob, base, synced, old, offset, view, hidden, None, out,
            );
        }
        let stock_ctx = super::native_entity_layers::StockLayerContext {
            is_player,
            local_player: false,
            invisible: synced.invisible(),
            in_world,
            player_name: None,
            alpha: f64::from(partial),
            camera,
            light,
            supported: if modded {
                StockLayerMask::EMPTY
            } else {
                resolved.supported
            },
            hidden,
        };
        self.mod_layer_geometry_with_state(
            lp,
            mob,
            base,
            old,
            synced,
            wire,
            pose,
            None,
            frame_draw.model(),
            added,
            &stock_ctx,
            partial,
            camera,
            explicit_view,
            light,
            extracted.as_ref(),
            out,
        );
    }
}

/// `verts` seen through `gui`, into `quads` far to near, each lit by
/// `Lighting.ENTITY_IN_UI` (`entity_in_ui_shade`). A face that looks away is
/// left out only when its render type culls (`culls_back_faces`): living
/// models draw as `entityCutoutNoCull`, as in the world, and their art can sit
/// on such a face (a chicken's legs are painted on their back and bottom
/// faces, seen through the transparent front ones).
fn seen_quads<const SHADE: bool>(verts: &[Vertex], gui: Mat4, quads: &mut Vec<SeenQuad>) {
    quads.clear();
    for q in verts.as_chunks::<4>().0 {
        if (q[0].layer & 0xffff) == sunrise_client_render::gfx::ARMOR_GLINT_ONLY_OVERLAY {
            continue;
        }
        let p: [Vec3; 4] =
            std::array::from_fn(|i| gui.transform_point3(Vec3::from_array(q[i].pos)));
        let n = (p[1] - p[0]).cross(p[2] - p[0]);
        // The winding gives inward normals: faces with n.z >= 0 point away.
        let back = n.z >= 0.0;
        if back && sunrise_client_render::mesher::culls_back_faces(q[0].normal[3]) {
            continue;
        }
        let color = if SHADE {
            // Lit by its outward normal, whichever way it faces, as vanilla's vertex normals.
            let shade = super::perspective::entity_in_ui_shade(-n.normalize_or_zero());
            let c = q[0].color;
            let ch = |s: u32| ((((c >> s) & 255) as f32 * shade) as u32) << s;
            (c & 0xFF00_0000) | ch(0) | ch(8) | ch(16)
        } else {
            q[0].color
        };
        let depth = p.iter().map(|v| v.z).sum::<f32>() / 4.0;
        let (mut corners, mut uv) = (p.map(|v| v.to_array()), std::array::from_fn(|i| q[i].uv));
        if back {
            // Seen from behind: the same quad wound towards the viewer, as the player preview's.
            corners.reverse();
            uv.reverse();
        }
        quads.push((depth, corners, uv, color, quads.len()));
    }
    // Far to near for translucent faces. Equal depths keep their emission order (the ordinal),
    // so a layer the model draws again over the same faces (a villager's type and profession
    // clothes over its body) stays after them and the depth test (LessEqual) shows the layer,
    // as the world's draw order does. In place, so the sort allocates nothing each frame.
    quads.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.4.cmp(&b.4)));
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

#[cfg(test)]
mod tests {
    fn vertex(pos: [f32; 3], w: i8, u: f32) -> Vertex {
        Vertex {
            pos,
            uv: [u, 0.0],
            layer: 0,
            color: 0xFFFF_FFFF,
            light: 0,
            normal: [0, 0, 0, w],
            glint_uv: [0.0; 2],
        }
    }
    /// A face at depth `z` looking towards the viewer (or away, reversed), its
    /// vertices' normal w `w` and its UVs marked `u`.
    pub fn face(z: f32, w: i8, u: f32, away: bool) -> [Vertex; 4] {
        let mut f = [
            vertex([0.0, 0.0, z], w, u),
            vertex([0.0, 1.0, z], w, u),
            vertex([1.0, 1.0, z], w, u),
            vertex([1.0, 0.0, z], w, u),
        ];
        if away {
            f.reverse();
        }
        f
    }

    use super::*;

    /// A posed vertex moves with the pose and its shading normal turns with it: a quarter turn
    /// about +y takes +x to -z. Its UV, colour and culling flag stay.
    #[test]
    fn a_posed_vertex_moves_and_turns_its_normal_and_keeps_its_cull_flag() {
        let cull = sunrise_client_render::mesher::SHADED_CULL_W;
        let mut v = vertex([1.0, 0.0, 0.0], cull, 0.25);
        v.normal = [127, 0, 0, cull];
        // A quarter turn about +y, exact: +x to -z, +z to +x.
        let quarter = Mat4::from_cols_array(&[
            0.0, 0.0, -1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ]);
        let pose = Mat4::from_translation(Vec3::new(0.0, 2.0, 0.0)) * quarter;
        let posed = posed_vertex(v, pose, &FaceNormals::new(pose));
        assert_eq!(posed.pos, [0.0, 2.0, -1.0]);
        assert_eq!(posed.normal, [0, 0, -127, cull]);
        assert_eq!((posed.uv, posed.color), (v.uv, v.color));
    }

    /// Normals turn by the pose's normal matrix (`PoseStack.Pose.transformNormal`), so a face
    /// stays lit from where it faces under a stretch; a vertex with no normal (shaded in its
    /// colour) keeps none, and a pose that scales to nothing gives no normal, not a non-finite
    /// one.
    #[test]
    fn a_stretched_pose_turns_normals_by_its_inverse_transpose() {
        let mut v = vertex([1.0, 1.0, 0.0], -127, 0.0);
        v.normal = [89, 89, 0, -127];
        let stretch = Mat4::from_scale(Vec3::new(2.0, 1.0, 1.0));
        let posed = posed_vertex(v, stretch, &FaceNormals::new(stretch));
        assert_eq!(posed.pos, [2.0, 1.0, 0.0]);
        // (89, 89) under diag(1/2, 1, 1), kept unit length: (1, 2) / sqrt 5, times 127 and
        // truncated as a packed normal is: (56, 113).
        assert_eq!(posed.normal, [56, 113, 0, -127]);

        let flat = vertex([1.0, 1.0, 0.0], 0, 0.0);
        assert_eq!(
            posed_vertex(flat, stretch, &FaceNormals::new(stretch)).normal,
            [0; 4]
        );

        let nothing = Mat4::from_scale(Vec3::ZERO);
        let squashed = posed_vertex(v, nothing, &FaceNormals::new(nothing));
        assert_eq!(squashed.pos, [0.0; 3]);
        assert_eq!(squashed.normal, [0, 0, 0, -127]);
    }

    /// Sky light 12 and block light 5, packed as a draw's light is.
    const WORLD_LIGHT: u32 = (12 * 16) | ((5 * 16) << 8);

    /// What `BlockEntityDrawContext::entity` answers and adds for `entity` under `pose`.
    fn drawn_in_world(
        game: &crate::game::ClientGame<'_>,
        lp: &crate::game::ClientTurn,
        entity: &GuiEntity,
        pose: Mat4,
    ) -> (Result<(), GuiEntityError>, Vec<Vertex>) {
        let mut surface = crate::game::client_side::native_block_entity_draw::tests::draw();
        surface.test_set_pose_light(pose, WORLD_LIGHT);
        let result = game.test_with_draw_context(lp, &mut surface, |ctx| ctx.entity(entity));
        (result, surface.test_into_vertices_raw())
    }

    /// The lowest and highest z of `vertices`.
    fn z_extent(vertices: &[Vertex]) -> (f32, f32) {
        axis_extent(vertices, 2)
    }

    /// The lowest and highest coordinate `axis` of `vertices`.
    fn axis_extent(vertices: &[Vertex], axis: usize) -> (f32, f32) {
        vertices
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), v| {
                (lo.min(v.pos[axis]), hi.max(v.pos[axis]))
            })
    }

    /// The entities world draws keep, by identity.
    fn world_made_kept() -> Vec<*const RefCell<(EntityBase, Mob, MobSyncedWork)>> {
        let mut kept: Vec<_> = WORLD.with_borrow(|world| {
            world
                .by_kind
                .values()
                .flat_map(|by_data| by_data.values().flatten())
                .map(|m| Rc::as_ptr(&m.mob))
                .collect()
        });
        kept.sort();
        kept
    }

    /// Whether `v` carries the hurt or dying red (overlay 1) or a white flash (16 to 31).
    fn overlaid(v: &Vertex) -> bool {
        matches!(v.layer & 0xffff, 1 | 16..=31)
    }

    /// The prepared data a world draw's game boots from.
    fn world_draw_root() -> std::path::PathBuf {
        crate::prepared_test_root::prepared_root(&[
            sunrise_core::prepared_test_support::STREAMING_INPUTS,
            sunrise_core::prepared_test_support::SERVER_INPUTS,
            &["entity-models.json", "gameplay-facts.json"],
        ])
    }

    /// `BlockEntityDrawContext::entity` (#5275) draws a zombie and a cow through their renderers
    /// into the draw's vertices, as `SpawnerRenderer.submitEntityInSpawner` does: feet on the
    /// pose's origin, at the draw's light, the cow facing +z, a moved pose moving the same
    /// vertices and a turned one turning them with their normals; each made once, and twelve
    /// distinct zombies drawn in turn are each made once too. A hurt and dying zombie and a
    /// swelling creeper draw with no red and no white flash while their death turn and swell
    /// still pose them and their state stays. A client entity draws at the pose, not where it
    /// stands. Unknown and non-living types, data of another type and a gone handle are refused
    /// with nothing drawn. (The dragon draws:
    /// `a_world_draw_draws_the_ender_dragon_with_its_eyes_added`.) In a fresh process: the game
    /// it boots publishes process-wide tables.
    #[test]
    #[ignore = "daily"]
    fn a_world_draw_draws_mobs_through_their_renderers_under_the_pose() {
        if crate::game::native_entity_refs::tests::run_fresh_cases(
            "game::client_side::gui_entity::tests::a_world_draw_draws_mobs_through_their_renderers_under_the_pose",
            "SUNRISE_WORLD_ENTITY_MOBS_CHILD",
            &["mobs"],
        ) {
            return;
        }
        crate::game::native_entity_refs::tests::with_game_role_client(
            world_draw_root(),
            sunrise_gameplay_common::game::execution_role::ExecutionRole::Client,
            |game| {
                game.with_here(|game, lp| {
                    let zombie = GuiEntity::kind("minecraft:zombie");
                    let (result, at_origin) = drawn_in_world(game, lp, &zombie, Mat4::IDENTITY);
                    assert_eq!(result, Ok(()));
                    assert!(!at_origin.is_empty());
                    assert!(
                        at_origin.iter().all(|v| v.pos[0].abs() < 1.0
                            && v.pos[2].abs() < 1.0
                            && v.pos[1] < 2.2),
                        "a zombie's size around the origin"
                    );
                    assert!(at_origin.iter().all(|v| v.light == WORLD_LIGHT));

                    let by = Vec3::new(3.0, 1.0, -2.0);
                    let (result, moved) =
                        drawn_in_world(game, lp, &zombie, Mat4::from_translation(by));
                    assert_eq!(result, Ok(()));
                    assert_eq!(moved.len(), at_origin.len());
                    for (a, b) in at_origin.iter().zip(&moved) {
                        let [x, y, z] = a.pos;
                        assert_eq!(b.pos, [x + 3.0, y + 1.0, z - 2.0]);
                        assert_eq!((a.uv, a.normal, a.color), (b.uv, b.normal, b.color));
                    }

                    let cow = GuiEntity::kind("minecraft:cow");
                    let (result, facing) = drawn_in_world(game, lp, &cow, Mat4::IDENTITY);
                    assert_eq!(result, Ok(()));
                    // Facing +z (`180 - yBodyRot` at a body yaw of 0): the head end is the +z end.
                    // No vanilla run gives the model's extent here, so this is the one sign check.
                    let (back, front) = z_extent(&facing);
                    assert!(
                        front > -back,
                        "the head reaches past the body's +z end: {back} {front}"
                    );
                    // A half turn about +y, exact: (x, y, z) to (-x, y, -z), normals alike.
                    let half_turn = Mat4::from_scale(Vec3::new(-1.0, 1.0, -1.0));
                    let (result, turned) = drawn_in_world(game, lp, &cow, half_turn);
                    assert_eq!(result, Ok(()));
                    assert_eq!(turned.len(), facing.len());
                    let mut shaded = 0;
                    for (a, b) in facing.iter().zip(&turned) {
                        let [x, y, z] = a.pos;
                        assert_eq!(b.pos, [-x, y, -z]);
                        let [nx, ny, nz, w] = a.normal;
                        assert_eq!(b.normal, [-nx, ny, -nz, w]);
                        shaded += usize::from([nx, ny, nz] != [0; 3]);
                    }
                    assert!(shaded > 0, "a living model's faces carry shading normals");
                    // Drawn again and again, the zombie and the cow are each made once.
                    let two = world_made_kept();
                    assert_eq!(two.len(), 2);
                    // Twelve distinct zombies drawn in turn, twice: each is made once and kept.
                    let numbered: Vec<GuiEntity> = (0..12)
                        .map(|i| {
                            let mut data = Compound::new();
                            data.insert("Health".into(), Tag::Float((1.0 + i as f32).to_bits()));
                            GuiEntity::with_data("minecraft:zombie", data)
                        })
                        .collect();
                    for entity in &numbered {
                        assert_eq!(drawn_in_world(game, lp, entity, Mat4::IDENTITY).0, Ok(()));
                    }
                    let fourteen = world_made_kept();
                    assert_eq!(fourteen.len(), 14);
                    assert!(two.iter().all(|m| fourteen.contains(m)));
                    for entity in &numbered {
                        assert_eq!(drawn_in_world(game, lp, entity, Mat4::IDENTITY).0, Ok(()));
                    }
                    assert_eq!(world_made_kept(), fourteen, "none made again");

                    // Hurt and dying: no red, the death turn still laid on the model.
                    let mut hurt = Compound::new();
                    hurt.insert("HurtTime".into(), Tag::Short(10));
                    hurt.insert("DeathTime".into(), Tag::Short(15));
                    let dying = GuiEntity::with_data("minecraft:zombie", hurt.clone());
                    let (result, fallen) = drawn_in_world(game, lp, &dying, Mat4::IDENTITY);
                    assert_eq!(result, Ok(()));
                    assert_eq!(fallen.len(), at_origin.len());
                    assert!(!fallen.iter().any(overlaid), "no hurt or dying red");
                    let positions = |v: &[Vertex]| v.iter().map(|v| v.pos).collect::<Vec<_>>();
                    assert_ne!(positions(&fallen), positions(&at_origin), "the death turn");
                    let made = WORLD.with_borrow(|world| {
                        world.by_kind["minecraft:zombie"]
                            .values()
                            .flatten()
                            .find(|m| m.data == hurt)
                            .map(|m| {
                                let mob = m.mob.borrow();
                                (mob.1.hurt_time, mob.1.death_time)
                            })
                    });
                    assert_eq!(made, Some((10, 15)), "its hurt and death stay");

                    // The blocks a mob wears or carries draw, with no red: a hurt snow golem's
                    // pumpkin (SnowGolemHeadLayer) and an enderman's block (CarriedBlockLayer).
                    let mut sheared = Compound::new();
                    sheared.insert("Pumpkin".into(), Tag::Byte(0));
                    let (result, bare) = drawn_in_world(
                        game,
                        lp,
                        &GuiEntity::with_data("minecraft:snow_golem", sheared),
                        Mat4::IDENTITY,
                    );
                    assert_eq!(result, Ok(()));
                    let mut hurt_golem = Compound::new();
                    hurt_golem.insert("HurtTime".into(), Tag::Short(10));
                    let (result, golem) = drawn_in_world(
                        game,
                        lp,
                        &GuiEntity::with_data("minecraft:snow_golem", hurt_golem),
                        Mat4::IDENTITY,
                    );
                    assert_eq!(result, Ok(()));
                    assert!(golem.len() > bare.len(), "the pumpkin draws");
                    // MushroomCowMushroomLayer: a hurt mooshroom's mushrooms take no red either.
                    let mut hurt_cow = Compound::new();
                    hurt_cow.insert("HurtTime".into(), Tag::Short(10));
                    let (result, mooshroom) = drawn_in_world(
                        game,
                        lp,
                        &GuiEntity::with_data("minecraft:mooshroom", hurt_cow),
                        Mat4::IDENTITY,
                    );
                    assert_eq!(result, Ok(()));
                    let (result, plain_cow) =
                        drawn_in_world(game, lp, &GuiEntity::kind("minecraft:cow"), Mat4::IDENTITY);
                    assert_eq!(result, Ok(()));
                    assert!(mooshroom.len() > plain_cow.len(), "the mushrooms draw");
                    assert!(!mooshroom.iter().any(overlaid), "no red on the mushrooms");
                    assert!(
                        !golem.iter().any(overlaid),
                        "no red on the golem or its pumpkin"
                    );
                    let (result, empty_handed) = drawn_in_world(
                        game,
                        lp,
                        &GuiEntity::kind("minecraft:enderman"),
                        Mat4::IDENTITY,
                    );
                    assert_eq!(result, Ok(()));
                    let mut carrying = Compound::new();
                    carrying.insert(
                        "carriedBlockState".into(),
                        Tag::String("minecraft:stone".into()),
                    );
                    let (result, carried) = drawn_in_world(
                        game,
                        lp,
                        &GuiEntity::with_data("minecraft:enderman", carrying),
                        Mat4::IDENTITY,
                    );
                    assert_eq!(result, Ok(()));
                    assert!(
                        carried.len() > empty_handed.len(),
                        "the carried block draws"
                    );

                    for kind in ["minecraft:item", "nomod:nothing"] {
                        let (result, vertices) =
                            drawn_in_world(game, lp, &GuiEntity::kind(kind), Mat4::IDENTITY);
                        assert_eq!(result, Err(GuiEntityError::UnknownType), "{kind}");
                        assert!(vertices.is_empty(), "{kind}");
                    }
                    let mut other = Compound::new();
                    other.insert("id".into(), Tag::String("minecraft:cow".into()));
                    let mislabelled = GuiEntity::with_data("minecraft:zombie", other);
                    let (result, vertices) = drawn_in_world(game, lp, &mislabelled, Mat4::IDENTITY);
                    assert_eq!(result, Err(GuiEntityError::BadData));
                    assert!(vertices.is_empty());

                    let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, client, "WorldEntityTest").unwrap();
                    let remote = game.client.remote.as_mut().unwrap();
                    remote.logged_in = true;
                    remote.entity_id = 7;
                    remote.profile = 42;
                    lp.common
                        .pl
                        .player
                        .set_live(sunrise_sim::motion::PlayerMotion::new(
                            game.common.motion,
                            Position::ZERO,
                        ));
                    // Turned (body yaw, head pitch and yaw all off zero): the copy stands still.
                    game.spawn_entity(
                        lp,
                        21,
                        "minecraft:zombie",
                        [100.5, 64.0, -40.5],
                        [90.0, 10.0, 45.0],
                    );
                    let tracked = game.entity(lp, 21).expect("tracked zombie handle");
                    let (result, existing) =
                        drawn_in_world(game, lp, &GuiEntity::existing(tracked), Mat4::IDENTITY);
                    assert_eq!(result, Ok(()));
                    assert_eq!(
                        game.client_pick_pose(lp, Target::Mob(21)).position,
                        Some([100.5, 64.0, -40.5])
                    );
                    assert_eq!(
                        game.client_entity_projection(lp, Target::Mob(21), |entity| entity
                            .projected_position()),
                        Some(Position::new(100.5, 64.0, -40.5))
                    );
                    // Drawn at the pose, not where it stands: as the zombie made from its type.
                    assert_eq!(
                        positions(&existing),
                        positions(&at_origin),
                        "a client zombie drawn at the pose, not where it stands"
                    );

                    // A swelling client creeper: no white flash, its swell still growing the model.
                    let (result, still) = drawn_in_world(
                        game,
                        lp,
                        &GuiEntity::kind("minecraft:creeper"),
                        Mat4::IDENTITY,
                    );
                    assert_eq!(result, Ok(()));
                    game.spawn_entity(lp, 22, "minecraft:creeper", [90.5, 64.0, -40.5], [0.0; 3]);
                    // At the draw's partial tick 0: 15 / 28 of the fuse, OverlayTexture.u 8.
                    let creeper_key = game.client.replicas.key_by_wire_i32(22).unwrap();
                    let mob = lp.common.lv.bodies.mobs.get_mut(creeper_key).unwrap();
                    mob.previous_swell = 15;
                    mob.swell = 16;
                    let creeper = game.entity(lp, 22).expect("tracked creeper handle");
                    let (result, swollen) =
                        drawn_in_world(game, lp, &GuiEntity::existing(creeper), Mat4::IDENTITY);
                    assert_eq!(result, Ok(()));
                    assert_eq!(swollen.len(), still.len());
                    assert!(!swollen.iter().any(overlaid), "no white flash");
                    assert_ne!(positions(&swollen), positions(&still), "the swell grows it");
                    let swell = lp
                        .common
                        .lv
                        .bodies
                        .mobs
                        .get(creeper_key)
                        .map(|m| (m.previous_swell, m.swell));
                    assert_eq!(swell, Some((15, 16)), "its swell stays");

                    // A sleeping villager keeps its bed's turn (`setupRotations`' sleep branch),
                    // whatever its body yaw: one turned and one not draw alike, and not as awake.
                    game.spawn_entity(
                        lp,
                        30,
                        "minecraft:villager",
                        [80.5, 64.0, -40.5],
                        [90.0, 20.0, 60.0],
                    );
                    game.spawn_entity(lp, 31, "minecraft:villager", [70.5, 64.0, -40.5], [0.0; 3]);
                    for id in [30, 31] {
                        let key = game.client.replicas.key_by_wire_i32(id).unwrap();
                        lp.common.lv.bodies.mobs.get_mut(key).unwrap().extra.ints[1] = 2;
                    }
                    let sleepers = [30, 31].map(|id| {
                        let handle = game.entity(lp, id).expect("tracked villager handle");
                        let (result, drawn) =
                            drawn_in_world(game, lp, &GuiEntity::existing(handle), Mat4::IDENTITY);
                        assert_eq!(result, Ok(()));
                        drawn
                    });
                    assert_eq!(positions(&sleepers[0]), positions(&sleepers[1]));
                    let (result, awake) = drawn_in_world(
                        game,
                        lp,
                        &GuiEntity::kind("minecraft:villager"),
                        Mat4::IDENTITY,
                    );
                    assert_eq!(result, Ok(()));
                    assert_ne!(positions(&sleepers[0]), positions(&awake), "the bed's pose");
                    game.remove_entity(lp, 21);
                    let (result, vertices) =
                        drawn_in_world(game, lp, &GuiEntity::existing(tracked), Mat4::IDENTITY);
                    assert_eq!(result, Err(GuiEntityError::NoEntity));
                    assert!(vertices.is_empty());

                    // The local player holding a sword and wearing a pumpkin, drawn in the world by a
                    // light that is not full bright (`GuiEntity::Existing` of its handle):
                    // `AvatarRenderer` has one `ItemInHandLayer` and one `CustomHeadLayer`, so each
                    // item draws once, by the draw's light.
                    use sunrise_items::items::ItemStack;
                    game.ensure_player_model(lp);
                    game.bind_local_replica(mod_api::EntityId::new(7).unwrap(), 42, true);
                    let player =
                        GuiEntity::existing(game.entity(lp, 7).expect("local player handle"));
                    let (result, bare_vertices) = drawn_in_world(game, lp, &player, Mat4::IDENTITY);
                    assert_eq!(result, Ok(()));
                    *game.common.held_mut(&mut lp.common) =
                        Some(ItemStack::new("minecraft:iron_sword", 1));
                    lp.common.pl.armor[0] = Some(ItemStack::new("minecraft:carved_pumpkin", 1));
                    let (result, dressed_vertices) =
                        drawn_in_world(game, lp, &player, Mat4::IDENTITY);
                    assert_eq!(result, Ok(()));
                    // The items as the world route draws them for the copy the draw makes.
                    let (mut base, mut mob, synced, wire, _) =
                        game.existing_gui_mob(lp, Target::Player).unwrap();
                    mob.body_yaw = 0.0;
                    mob.head_yaw = 0.0;
                    base.yaw = 0.0;
                    base.pitch = 0.0;
                    let pose = drawn_pose(&mob);
                    let old = LivePose::new(base.position(), 0.0, 0.0).old_living();
                    let offset =
                        sunrise_client::mobs::render::sample_render_offset(&mob, &base, 0.0);
                    let view = MobView {
                        camera: DVec3::ZERO,
                        alpha: 0.0,
                        light: WORLD_LIGHT,
                    };
                    let mut held = Vec::new();
                    game.held_item_geometry(
                        lp,
                        wire,
                        &pose,
                        &mob,
                        &base,
                        old,
                        synced.read(),
                        view,
                        offset,
                        true,
                        StockLayerMask::EMPTY,
                        None,
                        &mut held,
                    );
                    let mut head = Vec::new();
                    game.head_item_geometry(
                        lp,
                        wire,
                        &pose,
                        &mob,
                        &base,
                        old,
                        synced.read(),
                        DVec3::ZERO,
                        offset,
                        0.0,
                        WORLD_LIGHT,
                        true,
                        &mut head,
                    );
                    assert!(!held.is_empty(), "the sword draws");
                    assert!(!head.is_empty(), "the pumpkin draws");
                    // Each item's geometry appears once among the player's, whole: the world route
                    // draws it, the screen's does not draw a second copy.
                    let key =
                        |v: &Vertex| (v.pos.map(f32::to_bits), v.uv.map(f32::to_bits), v.light);
                    let runs = |item: &[Vertex]| {
                        dressed_vertices
                            .windows(item.len())
                            .filter(|w| w.iter().zip(item).all(|(a, b)| key(a) == key(b)))
                            .count()
                    };
                    assert_eq!(runs(&held), 1, "the sword draws once");
                    assert_eq!(runs(&head), 1, "the pumpkin draws once");
                    assert!(dressed_vertices.len() > bare_vertices.len());
                    assert!(
                        dressed_vertices.iter().all(|v| v.light == WORLD_LIGHT),
                        "everything by the draw's light, none full bright"
                    );
                })
            },
        );
    }

    /// The world frame moves the quads a draw tagged for the additive pass into its additive
    /// stream, untagged, and leaves each in place as a quad of no area, so offsets counted into
    /// the entity vertices stay right. With no draw having begun an additive pass, nothing is
    /// read: a tagged quad stays where it is.
    #[test]
    fn the_world_frame_moves_a_draws_additive_quads_to_the_additive_stream() {
        use crate::game::native_block_entity_draw::route_additive_pass;
        // A pass an earlier test on this thread began is looked at and done with.
        route_additive_pass(&mut [], &mut Vec::new());
        let body = face(0.0, 0, 0.25, false);
        let mut eye = face(1.0, 0, 0.5, false);
        for v in &mut eye {
            v.layer = 2 | ADDITIVE_PASS;
        }
        let mut frame: Vec<Vertex> = body.into_iter().chain(eye).collect();
        let mut additive = Vec::new();
        route_additive_pass(&mut frame, &mut additive);
        assert!(additive.is_empty());
        assert!(frame[4..].iter().all(|v| v.layer == 2 | ADDITIVE_PASS));

        let mut draw = crate::game::client_side::native_block_entity_draw::tests::draw();
        draw.begin_additive_pass(1);
        assert!(draw.test_additive());
        route_additive_pass(&mut frame, &mut additive);
        assert_eq!(additive.len(), 4);
        for (moved, was) in additive.iter().zip(&eye) {
            assert_eq!((moved.pos, moved.uv, moved.layer), (was.pos, was.uv, 2));
        }
        assert_eq!(frame.len(), 8);
        for (kept, was) in frame.iter().zip(&body) {
            assert_eq!(
                (kept.pos, kept.uv, kept.layer),
                (was.pos, was.uv, was.layer)
            );
        }
        assert!(
            frame[4..]
                .iter()
                .all(|v| v.pos == eye[0].pos && v.layer == 2),
            "the moved quad stays as one of no area"
        );
        // Looked at once: the next frame reads nothing until a draw begins a pass again.
        let mut again = vec![eye[0]; 4];
        route_additive_pass(&mut again, &mut additive);
        assert_eq!(additive.len(), 4);
        assert!(again.iter().all(|v| v.layer == 2 | ADDITIVE_PASS));
    }

    /// What `BlockEntityDrawContext::entity` answers and adds for `entity` under `pose`, at
    /// `partial` into the tick, in the world frame's entity pass.
    fn drawn_in_world_at(
        game: &crate::game::ClientGame<'_>,
        lp: &crate::game::ClientTurn,
        entity: &GuiEntity,
        pose: Mat4,
        partial: f32,
    ) -> (Result<(), GuiEntityError>, Vec<Vertex>) {
        let mut surface = BlockEntityDraw::posed(
            partial,
            0,
            WORLD_LIGHT,
            [0; 3],
            pose,
            sunrise_client::block_entity_render::diffuse_lights(false),
            Vec::new(),
        );
        let result = game.test_with_draw_context(lp, &mut surface, |ctx| ctx.entity(entity));
        (result, surface.test_into_vertices_raw())
    }

    /// `BlockEntityDrawContext::entity` (#5275) draws the ender dragon as
    /// `EnderDragonRenderer.submit` does: its body under the draw's pose and light, then its eyes
    /// (`RenderTypes.eyes`, full bright, marked for improved transparency) tagged for the
    /// frame's additive pass. Its `yRot` is 0, so its head points to `-z`; a half turn and a
    /// move place body and eyes exactly. Alive, it has no death rays and its body does not
    /// dissolve; at `DragonDeathTime` 100 its body dissolves at `ARGB.white(1 - 100 / 200)` and
    /// its 22 rays (`floor((t + t * t) / 2 * 60)` at `t = 0.5`) join the additive pass. A
    /// client dragon draws at the pose as the one made from its type, flaps at its flap lerped
    /// to the partial tick, and draws its healing beam to its nearest crystal scrolled by its own
    /// age. With no room for its body and its additive quads twice it is left out whole. Outside
    /// the world frame's entity pass and in a hand it is refused (`Unavailable`); its part, a
    /// gone dragon and data of another type are refused too. In a fresh process: the game it
    /// boots publishes process-wide tables.
    #[test]
    #[ignore = "daily"]
    fn a_world_draw_draws_the_ender_dragon_with_its_eyes_added() {
        use crate::game::native_block_entity_draw::AdditivePassRouted;
        use sunrise_client::gfx::{
            DISSOLVE_OVERLAY, DRAGON_RAYS_OVERLAY, EntityQuadCapacity, OIT_ENTITY,
        };
        if crate::game::native_entity_refs::tests::run_fresh_cases(
            "game::client_side::gui_entity::tests::a_world_draw_draws_the_ender_dragon_with_its_eyes_added",
            "SUNRISE_WORLD_ENTITY_DRAGON_CHILD",
            &["dragon"],
        ) {
            return;
        }
        crate::game::native_entity_refs::tests::with_game_role_client(
            world_draw_root(),
            sunrise_gameplay_common::game::execution_role::ExecutionRole::Client,
            |game| {
                game.with_here(|game, lp| {
                    let added = |v: &Vertex| v.layer & ADDITIVE_PASS != 0;
                    let positions = |v: &[Vertex]| v.iter().map(|v| v.pos).collect::<Vec<_>>();
                    let dragon = GuiEntity::kind(DRAGON);

                    // No additive pass follows outside the world frame's entity pass: refused.
                    let (result, vertices) = drawn_in_world(game, lp, &dragon, Mat4::IDENTITY);
                    assert_eq!(result, Err(GuiEntityError::Unavailable));
                    assert!(vertices.is_empty());

                    let routed = AdditivePassRouted::enter();
                    let (result, drawn) = drawn_in_world(game, lp, &dragon, Mat4::IDENTITY);
                    assert_eq!(result, Ok(()));
                    let first_eye = drawn.iter().position(added).expect("the eyes are drawn");
                    assert!(first_eye > 0, "the body is drawn first");
                    let (body, eyes) = drawn.split_at(first_eye);
                    assert!(eyes.iter().all(added), "the additive pass follows the body");
                    assert!(body.iter().all(|v| v.light == WORLD_LIGHT));
                    assert!(
                        body.iter()
                            .all(|v| v.layer & 0xffff != DISSOLVE_OVERLAY && v.layer & 0xffff != 1),
                        "alive and not hurt: no dissolve, no hurt flash"
                    );
                    assert!(
                        eyes.iter().all(|v| v.light == FULL_BRIGHT
                            && v.layer & 0xffff == 2
                            && v.layer & OIT_ENTITY != 0),
                        "RenderTypes.eyes: full bright, marked for improved transparency"
                    );
                    assert!(
                        !drawn
                            .iter()
                            .any(|v| v.layer & 0xffff == DRAGON_RAYS_OVERLAY),
                        "no death rays while alive"
                    );

                    // In a first-person hand the eyes would have no additive pass: refused.
                    let mut hand =
                        crate::game::client_side::native_block_entity_draw::tests::draw()
                            .in_first_person();
                    hand.test_set_pose_light(Mat4::IDENTITY, WORLD_LIGHT);
                    let result =
                        game.test_with_draw_context(lp, &mut hand, |ctx| ctx.entity(&dragon));
                    assert_eq!(result, Err(GuiEntityError::Unavailable));
                    assert!(hand.test_into_vertices_raw().is_empty());

                    // yRot 0: the head points to -z. No vanilla run gives the model's extent here,
                    // so this is the one sign check; the turn and the move below are exact.
                    let model = game.client.dragon_model.as_ref().expect("dragon model");
                    let head = part_vertex_range(model, "head");
                    assert!(body[head].iter().all(|v| v.pos[2] < 0.0), "the head at -z");
                    let half_turn = Mat4::from_scale(Vec3::new(-1.0, 1.0, -1.0));
                    let (result, turned) = drawn_in_world(game, lp, &dragon, half_turn);
                    assert_eq!(result, Ok(()));
                    assert_eq!(turned.len(), drawn.len());
                    for (a, b) in drawn.iter().zip(&turned) {
                        let [x, y, z] = a.pos;
                        assert_eq!(b.pos, [-x, y, -z]);
                    }
                    let (result, moved) = drawn_in_world(
                        game,
                        lp,
                        &dragon,
                        Mat4::from_translation(Vec3::new(3.0, 1.0, -2.0)),
                    );
                    assert_eq!(result, Ok(()));
                    assert_eq!(moved.len(), drawn.len());
                    for (a, b) in drawn.iter().zip(&moved) {
                        let [x, y, z] = a.pos;
                        assert_eq!(b.pos, [x + 3.0, y + 1.0, z - 2.0]);
                        assert_eq!((a.uv, a.layer, a.light), (b.uv, b.layer, b.light));
                    }

                    // The batch holds the eyes twice until the frame moves them: with room for the
                    // body and the eyes once, the dragon is left out whole; with room for both, drawn.
                    let (body_quads, eye_quads) = (body.len() / 4, eyes.len() / 4);
                    let most = EntityQuadCapacity::default_device().max_quads();
                    for (room, drawn_whole) in [
                        (body_quads + eye_quads, false),
                        (body_quads + 2 * eye_quads, true),
                    ] {
                        let mut tight =
                            crate::game::client_side::native_block_entity_draw::tests::draw()
                                .with_quad_budget(
                                    EntityQuadCapacity::default_device(),
                                    most - room,
                                );
                        tight.test_set_pose_light(Mat4::IDENTITY, WORLD_LIGHT);
                        let result =
                            game.test_with_draw_context(lp, &mut tight, |ctx| ctx.entity(&dragon));
                        assert_eq!(result, Ok(()));
                        assert_eq!(tight.test_additive(), drawn_whole, "room {room}");
                        let vertices = tight.test_into_vertices_raw();
                        let expected = if drawn_whole { drawn.len() } else { 0 };
                        assert_eq!(vertices.len(), expected, "room {room}");
                    }

                    // A pose that is not finite leaves every quad out, and with them every
                    // reservation: the draw holds nothing additive.
                    crate::game::native_block_entity_draw::route_additive_pass(
                        &mut [],
                        &mut Vec::new(),
                    );
                    let reserved = game.entity_batch_reserved_quads();
                    let mut lost =
                        crate::game::client_side::native_block_entity_draw::tests::draw();
                    lost.test_set_pose_light(Mat4::from_scale(Vec3::splat(f32::NAN)), WORLD_LIGHT);
                    let result =
                        game.test_with_draw_context(lp, &mut lost, |ctx| ctx.entity(&dragon));
                    assert_eq!(result, Ok(()));
                    assert!(!lost.test_additive());
                    assert!(lost.test_into_vertices_raw().is_empty());
                    assert_eq!(game.entity_batch_reserved_quads(), reserved);

                    // Dying at DragonDeathTime 100, partial 0: the body dissolves, white at alpha
                    // floor(0.5 * 255) = 127, and 22 rays of 3 quads join the additive pass.
                    let mut dying = Compound::new();
                    dying.insert("DragonDeathTime".into(), Tag::Int(100));
                    let (result, died) = drawn_in_world(
                        game,
                        lp,
                        &GuiEntity::with_data(DRAGON, dying),
                        Mat4::IDENTITY,
                    );
                    assert_eq!(result, Ok(()));
                    let first_added = died.iter().position(added).expect("eyes and rays");
                    assert!(
                    died[..first_added]
                        .iter()
                        .all(|v| v.layer & 0xffff == DISSOLVE_OVERLAY && v.color == 0x7FFF_FFFF),
                    "entityCutoutDissolve while dying"
                );
                    let rays = died[first_added..]
                        .iter()
                        .filter(|v| v.layer & 0xffff == DRAGON_RAYS_OVERLAY)
                        .count();
                    assert_eq!(rays, 22 * 3 * 4, "death rays");
                    assert!(died[first_added..].iter().all(added));

                    // `EnderDragon.tickDeath` removes the dragon at `dragonDeathTime` 200, so data
                    // past it draws as tick 200: `i32::MAX` draws the 60 rays of `t = 1`
                    // (`floor((1 + 1) / 2 * 60)`), not billions.
                    let dying_at = |game: &crate::game::ClientGame<'_>, ticks: i32| {
                        let mut data = Compound::new();
                        data.insert("DragonDeathTime".into(), Tag::Int(ticks));
                        drawn_in_world(
                            game,
                            lp,
                            &GuiEntity::with_data(DRAGON, data),
                            Mat4::IDENTITY,
                        )
                    };
                    let (result, last) = dying_at(game, 200);
                    assert_eq!(result, Ok(()));
                    let (result, past) = dying_at(game, i32::MAX);
                    assert_eq!(result, Ok(()));
                    assert_eq!(positions(&past), positions(&last));
                    let rays = past
                        .iter()
                        .filter(|v| v.layer & 0xffff == DRAGON_RAYS_OVERLAY)
                        .count();
                    assert_eq!(rays, 60 * 3 * 4, "the rays of tick 200");

                    // A budget too small for the dying dragon, its body and its additive quads twice
                    // (one quad of room, and one quad short), makes none of it: the scratch its eyes
                    // and rays go to is never written. With exactly that room it is drawn whole.
                    let past_added = past.iter().filter(|v| added(v)).count() / 4;
                    let need = past.len() / 4 + past_added;
                    let most = EntityQuadCapacity::default_device().max_quads();
                    for room in [1, need - 1, need] {
                        DRAGON_ADDED.with_borrow_mut(|scratch| *scratch = Vec::new());
                        let mut tight =
                            crate::game::client_side::native_block_entity_draw::tests::draw()
                                .with_quad_budget(
                                    EntityQuadCapacity::default_device(),
                                    most - room,
                                );
                        tight.test_set_pose_light(Mat4::IDENTITY, WORLD_LIGHT);
                        let mut data = Compound::new();
                        data.insert("DragonDeathTime".into(), Tag::Int(i32::MAX));
                        let dying = GuiEntity::with_data(DRAGON, data);
                        let result =
                            game.test_with_draw_context(lp, &mut tight, |ctx| ctx.entity(&dying));
                        assert_eq!(result, Ok(()));
                        let fits = room == need;
                        assert_eq!(tight.test_additive(), fits, "room {room}");
                        assert_eq!(
                            DRAGON_ADDED.with_borrow(Vec::capacity) > 0,
                            fits,
                            "made only when it fits: room {room}"
                        );
                        let vertices = tight.test_into_vertices_raw();
                        assert_eq!(
                            vertices.len(),
                            if fits { past.len() } else { 0 },
                            "room {room}"
                        );
                    }
                    crate::game::native_block_entity_draw::route_additive_pass(
                        &mut [],
                        &mut Vec::new(),
                    );

                    let mut other = Compound::new();
                    other.insert("id".into(), Tag::String("minecraft:zombie".into()));
                    let (result, vertices) = drawn_in_world(
                        game,
                        lp,
                        &GuiEntity::with_data(DRAGON, other),
                        Mat4::IDENTITY,
                    );
                    assert_eq!(result, Err(GuiEntityError::BadData));
                    assert!(vertices.is_empty());

                    let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, client, "WorldDragonTest").unwrap();
                    let remote = game.client.remote.as_mut().unwrap();
                    remote.logged_in = true;
                    remote.entity_id = 7;
                    remote.profile = 42;
                    lp.common
                        .pl
                        .player
                        .set_live(sunrise_sim::motion::PlayerMotion::new(
                            game.common.motion,
                            Position::ZERO,
                        ));
                    game.spawn_entity(lp, 15, DRAGON, [100.5, 80.0, -40.5], [90.0, 0.0, 90.0]);
                    let tracked =
                        GuiEntity::existing(game.entity(lp, 15).expect("tracked dragon handle"));
                    let part = game.entity(lp, 16).expect("dragon part handle");
                    // extractRenderState's flap: lerp(partial, oFlapTime, flapTime).
                    let dragon_key = game.client.replicas.key_by_wire_i32(15).unwrap();
                    let set_flap = |lp: &mut crate::game::ClientTurn, old: f32, now: f32| {
                        let d = lp
                            .common
                            .lv
                            .bodies
                            .dragons
                            .get_mut(dragon_key)
                            .expect("client dragon");
                        (d.old_flap, d.flap) = (old, now);
                    };
                    // Still, as the dragon made from its type is.
                    set_flap(lp, 0.0, 0.0);
                    let (result, existing) = drawn_in_world(game, lp, &tracked, Mat4::IDENTITY);
                    assert_eq!(result, Ok(()));
                    assert_eq!(
                        positions(&existing),
                        positions(&drawn),
                        "a client dragon drawn at the pose as the one made from its type"
                    );

                    set_flap(lp, 0.3, 0.3);
                    let (_, held) = drawn_in_world_at(game, lp, &tracked, Mat4::IDENTITY, 0.0);
                    set_flap(lp, 0.2, 0.4);
                    let (_, halfway) = drawn_in_world_at(game, lp, &tracked, Mat4::IDENTITY, 0.5);
                    let (_, started) = drawn_in_world_at(game, lp, &tracked, Mat4::IDENTITY, 0.0);
                    assert_eq!(
                        positions(&halfway),
                        positions(&held),
                        "0.2 + (0.4 - 0.2) * 0.5"
                    );
                    assert_ne!(positions(&started), positions(&held));

                    // submitCrystalBeams to the nearest crystal, scrolled by the dragon's age
                    // (`ageInTicks`): tick 50 at partial 0 starts the beam's V at -50 * 0.01.
                    let beam = |v: &Vertex| v.layer & 0xffff == 6;
                    assert!(!existing.iter().any(beam), "no crystal, no beam");
                    crate::game::client_side::native_render_pair_tests::spawn_entity(
                        game,
                        lp,
                        "minecraft:end_crystal",
                        30,
                        [103.5, 80.0, -40.5],
                        0,
                    );
                    let at = game.client.replicas.key_by_wire_i32(30).unwrap();
                    {
                        let d = lp
                            .common
                            .lv
                            .bodies
                            .dragons
                            .get_mut(dragon_key)
                            .expect("client dragon");
                        d.nearest_crystal = Some(at);
                        d.ticks = 50;
                    }
                    let (result, beamed) = drawn_in_world(game, lp, &tracked, Mat4::IDENTITY);
                    assert_eq!(result, Ok(()));
                    let beam_vertices: Vec<&Vertex> = beamed.iter().filter(|v| beam(v)).collect();
                    assert_eq!(beam_vertices.len(), 8 * 4, "eight sides");
                    assert!(
                        beam_vertices
                            .iter()
                            .filter(|v| v.color == 0xFF00_0000)
                            .all(|v| v.uv[1] == -0.5),
                        "the dragon's age scrolls the beam"
                    );

                    // A client dragon still dying past the server's removal tick, waiting for the
                    // remove packet, draws at its real death time as the world does: at 205
                    // (`t = 1.025`) `floor((t + t * t) / 2 * 60)` is 62 rays. The same tick in data
                    // is taken as 200: 60 rays.
                    let ray_vertices = |v: &[Vertex]| {
                        v.iter()
                            .filter(|v| v.layer & 0xffff == DRAGON_RAYS_OVERLAY)
                            .count()
                    };
                    lp.common
                        .lv
                        .bodies
                        .dragons
                        .get_mut(dragon_key)
                        .expect("client dragon")
                        .death_time = 205;
                    let (result, still_dying) = drawn_in_world(game, lp, &tracked, Mat4::IDENTITY);
                    assert_eq!(result, Ok(()));
                    assert_eq!(
                        ray_vertices(&still_dying),
                        62 * 3 * 4,
                        "the rays of tick 205"
                    );
                    let mut data = Compound::new();
                    data.insert("DragonDeathTime".into(), Tag::Int(205));
                    let (result, capped) = drawn_in_world(
                        game,
                        lp,
                        &GuiEntity::with_data(DRAGON, data),
                        Mat4::IDENTITY,
                    );
                    assert_eq!(result, Ok(()));
                    assert_eq!(ray_vertices(&capped), 60 * 3 * 4, "data capped at tick 200");
                    lp.common
                        .lv
                        .bodies
                        .dragons
                        .get_mut(dragon_key)
                        .expect("client dragon")
                        .death_time = 0;

                    let (result, vertices) =
                        drawn_in_world(game, lp, &GuiEntity::existing(part), Mat4::IDENTITY);
                    assert_eq!(result, Err(GuiEntityError::NoEntity));
                    assert!(vertices.is_empty());
                    game.remove_entity(lp, 15);
                    let (result, vertices) = drawn_in_world(game, lp, &tracked, Mat4::IDENTITY);
                    assert_eq!(result, Err(GuiEntityError::NoEntity));
                    assert!(vertices.is_empty());
                    drop(routed);
                })
            },
        );
    }

    /// A quad a block wide at the origin, as a renderer draws it.
    const MARK: [[f32; 3]; 4] = [
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
    ];
    /// A quad a block wide, three blocks up, as the cow's layer draws it.
    const LAYER_MARK: [[f32; 3]; 4] = [
        [0.0, 4.0, 0.0],
        [0.0, 3.0, 0.0],
        [1.0, 3.0, 0.0],
        [1.0, 4.0, 0.0],
    ];
    const UNIT_UV: [[f32; 2]; 4] = [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]];

    /// What the registered zombie renderer's calls returned, each time it was asked:
    /// `textured_quad`, `quad`, `entity` of a cow, `entity` of a zombie (itself).
    type RendererCall = (
        bool,
        bool,
        Result<(), GuiEntityError>,
        Result<(), GuiEntityError>,
    );

    /// The registered zombie renderer's mode: its quads and nesting (`DRAWS`), that and the
    /// dragon (`DRAWS_A_DRAGON`), or no quad at all and only a zombie of new data each call
    /// (`RECURSES`), as a mod counting its calls would make one.
    const DRAWS: u8 = 0;
    const DRAWS_A_DRAGON: u8 = 1;
    const RECURSES: u8 = 2;
    /// Nests a cow and, in the world pass, a dragon, then fails (`Err`).
    const FAILS: u8 = 3;

    /// The zombie's registered renderer: a dynamic-texture quad and a stone quad at `MARK`,
    /// then a cow, then a zombie of new data (its `Health` the call's number), recording what
    /// each returned, and in `DRAWS_A_DRAGON` the dragon.
    struct NestingRenderer {
        render_type: std::sync::Arc<std::sync::Mutex<Option<mod_api::RenderTypeRef>>>,
        calls: std::sync::Arc<std::sync::Mutex<Vec<RendererCall>>>,
        mode: std::sync::Arc<std::sync::atomic::AtomicU8>,
        asked: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        dragons: std::sync::Arc<std::sync::Mutex<Vec<Result<(), GuiEntityError>>>>,
    }

    impl NestingRenderer {
        /// A zombie of data no call made before.
        fn fresh_zombie(&self) -> GuiEntity {
            let n = self
                .asked
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let mut data = Compound::new();
            data.insert("Health".into(), Tag::Float((100.0 + n as f32).to_bits()));
            GuiEntity::with_data("minecraft:zombie", data)
        }
    }

    impl mod_api::EntityRenderer for NestingRenderer {
        fn submit(
            &self,
            _: &mod_api::EntityRenderState,
            draw: &mut dyn mod_api::BlockEntityDrawContext,
        ) -> Result<(), String> {
            let mode = self.mode.load(std::sync::atomic::Ordering::Relaxed);
            if mode == FAILS {
                let _ = draw.entity(&GuiEntity::kind("minecraft:cow"));
                let dragon = draw.entity(&GuiEntity::kind(DRAGON));
                self.dragons.lock().unwrap().push(dragon);
                return Err("fails after nested draws".into());
            }
            if mode == RECURSES {
                let deeper = draw.entity(&self.fresh_zombie());
                self.calls
                    .lock()
                    .unwrap()
                    .push((false, false, Ok(()), deeper));
                return Ok(());
            }
            let render_type = self.render_type.lock().unwrap().expect("render type set");
            let textured = draw.textured_quad(render_type, MARK, UNIT_UV, 0xFF_FF_FF);
            let plain = draw.quad("block/stone", MARK, [0.0, 0.0, 16.0, 16.0], 0xFF_FF_FF);
            let cow = draw.entity(&GuiEntity::kind("minecraft:cow"));
            let itself = draw.entity(&self.fresh_zombie());
            if mode == DRAWS_A_DRAGON {
                let dragon = draw.entity(&GuiEntity::kind(DRAGON));
                self.dragons.lock().unwrap().push(dragon);
            }
            self.calls
                .lock()
                .unwrap()
                .push((textured, plain, cow, itself));
            Ok(())
        }
    }

    /// A block entity's part that keeps its geometry (`keep`) and draws `entity` in it, counting
    /// its submits.
    struct KeepingPart {
        entity: &'static str,
        submits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    use mod_api::{BlockEntityPart, BlockPart};

    #[mod_api::sunrise_part]
    impl BlockPart for KeepingPart {}

    #[mod_api::sunrise_part]
    impl BlockEntityPart for KeepingPart {
        fn block_entity_submit(
            &self,
            _: &dyn mod_api::ClientHost,
            event: &mut mod_api::BlockEntitySubmitEvent<'_>,
        ) {
            self.submits
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            event.draw.keep();
            let _ = event.draw.entity(&GuiEntity::kind(self.entity));
        }
    }

    /// The cow's added layer: a stone quad at `LAYER_MARK`, counting its calls.
    struct MarkLayer(std::sync::Arc<std::sync::atomic::AtomicUsize>);

    impl mod_api::EntityRenderLayer for MarkLayer {
        fn submit(
            &self,
            _: &mod_api::EntityRenderState,
            _: Option<&dyn mod_api::FrameModel>,
            draw: &mut dyn mod_api::BlockEntityDrawContext,
            _: &mut dyn mod_api::StockLayerDraw,
        ) -> Result<(), String> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            draw.quad(
                "block/stone",
                LAYER_MARK,
                [0.0, 0.0, 16.0, 16.0],
                0xFF_FF_FF,
            );
            Ok(())
        }
    }

    /// The snow golem's added layer: the dragon, then, while set, the hidden stock head redrawn.
    struct DragonThenHead(std::sync::Arc<std::sync::atomic::AtomicBool>);

    impl mod_api::EntityRenderLayer for DragonThenHead {
        fn submit(
            &self,
            _: &mod_api::EntityRenderState,
            _: Option<&dyn mod_api::FrameModel>,
            draw: &mut dyn mod_api::BlockEntityDrawContext,
            stock: &mut dyn mod_api::StockLayerDraw,
        ) -> Result<(), String> {
            let _ = draw.entity(&GuiEntity::kind(DRAGON));
            if self.0.load(std::sync::atomic::Ordering::Relaxed) {
                stock.draw_stock_layer(StockLayer::SnowGolemHead)?;
            }
            Ok(())
        }
    }

    /// The pig's registered renderer: the dragon alone, recording what each call returned.
    struct DragonRenderer(std::sync::Arc<std::sync::Mutex<Vec<Result<(), GuiEntityError>>>>);

    impl mod_api::EntityRenderer for DragonRenderer {
        fn submit(
            &self,
            _: &mod_api::EntityRenderState,
            draw: &mut dyn mod_api::BlockEntityDrawContext,
        ) -> Result<(), String> {
            let dragon = draw.entity(&GuiEntity::kind(DRAGON));
            self.0.lock().unwrap().push(dragon);
            Ok(())
        }
    }

    struct NestingMod {
        renderer: std::sync::Arc<dyn mod_api::EntityRenderer>,
        layer: std::sync::Arc<dyn mod_api::EntityRenderLayer>,
        /// The pig's renderer (`DragonRenderer`) and its added layer (`MarkLayer`).
        pig: (
            std::sync::Arc<dyn mod_api::EntityRenderer>,
            std::sync::Arc<dyn mod_api::EntityRenderLayer>,
        ),
        /// The snow golem's added layer (`DragonThenHead`).
        golem: std::sync::Arc<dyn mod_api::EntityRenderLayer>,
        /// The submits of the block entity keeping a dragon, and of the one keeping a zombie.
        kept: [std::sync::Arc<std::sync::atomic::AtomicUsize>; 2],
    }

    use mod_api::Hooks;

    #[mod_api::__subscriptions]
    impl Hooks for NestingMod {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            for ((name, block, entity), submits) in [
                ("keeps_a_dragon", "minecraft:stone", DRAGON),
                ("keeps_a_zombie", "minecraft:dirt", "minecraft:zombie"),
            ]
            .into_iter()
            .zip(&self.kept)
            {
                let kind = r.block_entity_type(name).blocks(&[block]).build();
                r.block_entity_part(
                    &kind,
                    KeepingPart {
                        entity,
                        submits: submits.clone(),
                    },
                )
                .unwrap();
            }
        }
        fn register_entity_renderers(
            &self,
            _: &mod_api::RegistrationContext,
            event: &mut mod_api::RegisterEntityRenderersEvent<'_>,
        ) {
            event
                .renderers
                .register("minecraft:zombie".into(), self.renderer.clone());
            event
                .renderers
                .register("minecraft:pig".into(), self.pig.0.clone());
        }
        fn register_entity_layers(
            &self,
            _: &mod_api::RegistrationContext,
            event: &mut mod_api::RegisterEntityLayersEvent<'_>,
        ) {
            event
                .layers
                .add(
                    mod_api::LayerTarget::Entity("minecraft:cow".into()),
                    self.layer.clone(),
                )
                .unwrap();
            event
                .layers
                .add(
                    mod_api::LayerTarget::Entity("minecraft:pig".into()),
                    self.pig.1.clone(),
                )
                .unwrap();
            let golem = mod_api::LayerTarget::Entity("minecraft:snow_golem".into());
            event.layers.add(golem.clone(), self.golem.clone()).unwrap();
            event.layers.hide(golem, StockLayer::SnowGolemHead).unwrap();
        }
    }

    /// Whether some quad of `vertices` stands at `corners`.
    fn has_quad_at(vertices: &[Vertex], corners: [[f32; 3]; 4]) -> bool {
        vertices
            .as_chunks::<4>()
            .0
            .iter()
            .any(|q| std::array::from_fn::<_, 4, _>(|i| q[i].pos) == corners)
    }

    /// `BlockEntityDrawContext::entity` (#5275) of a zombie with a registered renderer: the
    /// renderer draws in place of its model, from a real registered callback, and nests a cow
    /// whose added layer draws too, while the zombie drawn inside its own draw is refused
    /// (`Nested`). The renderer and the cow keep the destination's rules: in the world its
    /// dynamic-texture quad draws, in a first-person hand it is refused as the hand's own are;
    /// with room for two quads left in the batch the renderer's two quads fill it and the cow
    /// makes nothing, its layer not asked; with none left the renderer is not asked at all. In a
    /// fresh process: the mods, their renderer tables and the game publish process-wide state.
    #[test]
    #[ignore = "daily"]
    fn a_world_draw_keeps_the_draws_rules_through_a_registered_renderer_and_what_it_nests() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};
        use sunrise_client::gfx::{DYNAMIC_TEXTURE_SOLID_OVERLAY, EntityQuadCapacity};
        use sunrise_client_render::mod_pipelines::{BuiltinRenderType, Pipelines};
        if crate::game::native_entity_refs::tests::run_fresh_cases(
            "game::client_side::gui_entity::tests::a_world_draw_keeps_the_draws_rules_through_a_registered_renderer_and_what_it_nests",
            "SUNRISE_WORLD_ENTITY_RENDERER_CHILD",
            &["registered"],
        ) {
            return;
        }
        let render_type = Arc::new(Mutex::new(None));
        let calls = Arc::new(Mutex::new(Vec::<RendererCall>::new()));
        let layer_calls = Arc::new(AtomicUsize::new(0));
        let mode = Arc::new(std::sync::atomic::AtomicU8::new(DRAWS));
        let dragons = Arc::new(Mutex::new(Vec::new()));
        let kept = [Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0))];
        let pig_dragons = Arc::new(Mutex::new(Vec::new()));
        let pig_layer_calls = Arc::new(AtomicUsize::new(0));
        let redraw = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "nesting",
            Box::new(NestingMod {
                renderer: Arc::new(NestingRenderer {
                    render_type: render_type.clone(),
                    calls: calls.clone(),
                    mode: mode.clone(),
                    asked: Arc::new(AtomicUsize::new(0)),
                    dragons: dragons.clone(),
                }),
                layer: Arc::new(MarkLayer(layer_calls.clone())),
                pig: (
                    Arc::new(DragonRenderer(pig_dragons.clone())),
                    Arc::new(MarkLayer(pig_layer_calls.clone())),
                ),
                golem: Arc::new(DragonThenHead(redraw.clone())),
                kept: kept.clone(),
            }),
        )]
        .into();
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_game_role_client(
                world_draw_root(),
                sunrise_gameplay_common::game::execution_role::ExecutionRole::Client,
                |game| {
                    game.with_here(|game, lp| {
                        crate::game::client_side::mods_client::register_entity_renderers(
                            sunrise_gameplay_common::game::execution_role::ExecutionRole::Client,
                        );
                        game.resolve_entity_renderers(lp);
                        // With room for all but a layer's stock redraw, only the redraw is cut.
                        {
                            let _routed =
                                crate::game::native_block_entity_draw::AdditivePassRouted::enter();
                            let mut pumpkin = Compound::new();
                            pumpkin.insert("Pumpkin".into(), Tag::Byte(1));
                            let golem = GuiEntity::with_data("minecraft:snow_golem", pumpkin);
                            let tagged = |v: &[Vertex]| {
                                v.iter().filter(|v| v.layer & ADDITIVE_PASS != 0).count()
                            };
                            let (_, bare) = drawn_in_world(game, lp, &golem, Mat4::IDENTITY);
                            redraw.store(true, Ordering::Relaxed);
                            let (_, headed) = drawn_in_world(game, lp, &golem, Mat4::IDENTITY);
                            assert!(headed.len() > bare.len(), "the redrawn head draws");
                            let room = (bare.len() + tagged(&bare)) / 4;
                            let most = EntityQuadCapacity::default_device().max_quads();
                            let mut snug =
                                crate::game::client_side::native_block_entity_draw::tests::draw()
                                    .with_quad_budget(
                                        EntityQuadCapacity::default_device(),
                                        most - room,
                                    );
                            let result = game
                                .test_with_draw_context(lp, &mut snug, |ctx| ctx.entity(&golem));
                            assert_eq!(result, Ok(()));
                            assert!(snug.test_additive(), "the dragon's eyes are held");
                            assert_eq!(snug.test_vertices().len(), bare.len());
                            crate::game::native_block_entity_draw::route_additive_pass(
                                &mut [],
                                &mut Vec::new(),
                            );
                        }
                        // A live dynamic texture, as a mod makes one.
                        let mut render = sunrise_client_render::assets::RenderAssets::unpublished();
                        render.mod_pipelines = Pipelines::load(
                            &sunrise_assets::resource_source::ResourceSource::directory(
                                "/nonexistent/sunrise-test-assets".into(),
                            ),
                            7,
                        )
                        .unwrap();
                        game.client.client_pack.render = Arc::new(render);
                        let texture = mod_api::Identifier::parse("nesting:dynamic/panel").unwrap();
                        game.client.dynamic_textures.bind(1, 64);
                        game.client
                            .dynamic_textures
                            .create("nesting", &texture, [2, 2], 1, &[0x7f; 16], |_| Ok(()))
                            .unwrap();
                        *render_type.lock().unwrap() = Some(
                            game.client
                                .client_pack
                                .render
                                .textured_render_type(BuiltinRenderType::EntitySolid, &texture)
                                .unwrap(),
                        );
                        let zombie = GuiEntity::kind("minecraft:zombie");
                        let dynamic =
                            |v: &Vertex| v.layer & 0xffff == DYNAMIC_TEXTURE_SOLID_OVERLAY;

                        // The cow alone: its model, then its added layer's quad.
                        let (result, cow) = drawn_in_world(
                            game,
                            lp,
                            &GuiEntity::kind("minecraft:cow"),
                            Mat4::IDENTITY,
                        );
                        assert_eq!(result, Ok(()));
                        assert!(cow.len() > 4);
                        assert!(has_quad_at(&cow, LAYER_MARK), "the added layer draws");
                        assert_eq!(layer_calls.load(Ordering::Relaxed), 1);

                        // In the world: both quads, the nested cow with its layer, no zombie model.
                        let (result, world) = drawn_in_world(game, lp, &zombie, Mat4::IDENTITY);
                        assert_eq!(result, Ok(()));
                        assert_eq!(
                            calls.lock().unwrap().last(),
                            Some(&(true, true, Ok(()), Err(GuiEntityError::Nested)))
                        );
                        assert_eq!(world.len(), 8 + cow.len(), "two quads and the cow");
                        assert_eq!(world.iter().filter(|v| dynamic(v)).count(), 4);
                        assert!(has_quad_at(&world, MARK));
                        assert!(has_quad_at(&world, LAYER_MARK), "the nested cow's layer");
                        assert_eq!(layer_calls.load(Ordering::Relaxed), 2);

                        // A moved pose moves what the renderer and the cow drew alike.
                        let by = Vec3::new(2.0, -1.0, 3.0);
                        let (result, moved) =
                            drawn_in_world(game, lp, &zombie, Mat4::from_translation(by));
                        assert_eq!(result, Ok(()));
                        assert_eq!(moved.len(), world.len());
                        assert!(has_quad_at(
                            &moved,
                            LAYER_MARK.map(|c| (Vec3::from(c) + by).into())
                        ));
                        assert_eq!(layer_calls.load(Ordering::Relaxed), 3);

                        // In a first-person hand: the dynamic-texture quad is refused.
                        let mut hand =
                            crate::game::client_side::native_block_entity_draw::tests::draw()
                                .track_normal_pose()
                                .in_first_person();
                        hand.test_set_pose_light(Mat4::IDENTITY, WORLD_LIGHT);
                        let result =
                            game.test_with_draw_context(lp, &mut hand, |ctx| ctx.entity(&zombie));
                        assert_eq!(result, Ok(()));
                        let hand = hand.test_into_vertices_raw();
                        assert_eq!(
                            calls.lock().unwrap().last(),
                            Some(&(false, true, Ok(()), Err(GuiEntityError::Nested)))
                        );
                        assert!(!hand.iter().any(dynamic), "no dynamic texture in the hand");
                        assert_eq!(hand.len(), 4 + cow.len());
                        assert!(has_quad_at(&hand, LAYER_MARK));
                        assert_eq!(layer_calls.load(Ordering::Relaxed), 4);

                        // Room for two quads: the renderer's two fill the batch, the cow makes none.
                        let most = EntityQuadCapacity::default_device().max_quads();
                        let mut tight =
                            crate::game::client_side::native_block_entity_draw::tests::draw()
                                .with_quad_budget(EntityQuadCapacity::default_device(), most - 2);
                        tight.test_set_pose_light(Mat4::IDENTITY, WORLD_LIGHT);
                        let result =
                            game.test_with_draw_context(lp, &mut tight, |ctx| ctx.entity(&zombie));
                        assert_eq!(result, Ok(()));
                        assert_eq!(tight.test_into_vertices_raw().len(), 8);
                        assert_eq!(
                            calls.lock().unwrap().last(),
                            Some(&(true, true, Ok(()), Ok(())))
                        );
                        assert_eq!(
                            layer_calls.load(Ordering::Relaxed),
                            4,
                            "the cow's layer not asked"
                        );

                        // No room: nothing is asked or drawn.
                        let asked = calls.lock().unwrap().len();
                        let mut full =
                            crate::game::client_side::native_block_entity_draw::tests::draw()
                                .with_quad_budget(EntityQuadCapacity::default_device(), most);
                        full.test_set_pose_light(Mat4::IDENTITY, WORLD_LIGHT);
                        let result =
                            game.test_with_draw_context(lp, &mut full, |ctx| ctx.entity(&zombie));
                        assert_eq!(result, Ok(()));
                        assert!(full.test_into_vertices_raw().is_empty());
                        assert_eq!(calls.lock().unwrap().len(), asked, "the renderer not asked");

                        // A renderer that submits no quad and asks for a zombie of new data each call
                        // is refused one level down: a zombie is already being drawn.
                        mode.store(RECURSES, Ordering::Relaxed);
                        let asked = calls.lock().unwrap().len();
                        let (result, recursed) = drawn_in_world(game, lp, &zombie, Mat4::IDENTITY);
                        assert_eq!(result, Ok(()));
                        assert!(recursed.is_empty());
                        let made = calls.lock().unwrap()[asked..].to_vec();
                        assert_eq!(made, [(false, false, Ok(()), Err(GuiEntityError::Nested))]);

                        // A dragon the renderer draws marks the destination for the additive pass,
                        // in the world frame's entity pass; outside it, it is refused.
                        mode.store(DRAWS_A_DRAGON, Ordering::Relaxed);
                        let mut outside =
                            crate::game::client_side::native_block_entity_draw::tests::draw();
                        let result = game
                            .test_with_draw_context(lp, &mut outside, |ctx| ctx.entity(&zombie));
                        assert_eq!(result, Ok(()));
                        assert!(!outside.test_additive());
                        assert_eq!(
                            dragons.lock().unwrap().last(),
                            Some(&Err(GuiEntityError::Unavailable))
                        );
                        let tagged = |v: &[Vertex]| {
                            v.iter().filter(|v| v.layer & ADDITIVE_PASS != 0).count()
                        };
                        // The dragon's eyes, as a routed draw of the dragon alone tags them.
                        let dragon_eyes;
                        {
                            let _routed =
                                crate::game::native_block_entity_draw::AdditivePassRouted::enter();
                            let (result, alone) =
                                drawn_in_world(game, lp, &GuiEntity::kind(DRAGON), Mat4::IDENTITY);
                            assert_eq!(result, Ok(()));
                            dragon_eyes = tagged(&alone);
                            let mut inside =
                                crate::game::client_side::native_block_entity_draw::tests::draw();
                            let result = game
                                .test_with_draw_context(lp, &mut inside, |ctx| ctx.entity(&zombie));
                            assert_eq!(result, Ok(()));
                            assert!(inside.test_additive(), "the destination holds the eyes");
                            assert_eq!(dragons.lock().unwrap().last(), Some(&Ok(())));
                            assert_eq!(tagged(inside.test_vertices()), dragon_eyes);
                            let whole = inside.test_vertices().len() / 4;

                            // Room for the renderer's quads and the dragon once, not twice: the
                            // dragon is left out whole, the destination holds no additive quad and
                            // later draws reserve nothing more for it.
                            crate::game::native_block_entity_draw::route_additive_pass(
                                &mut [],
                                &mut Vec::new(),
                            );
                            let reserved = game.entity_batch_reserved_quads();
                            let most = EntityQuadCapacity::default_device().max_quads();
                            let mut tight =
                                crate::game::client_side::native_block_entity_draw::tests::draw()
                                    .with_quad_budget(
                                        EntityQuadCapacity::default_device(),
                                        most - whole,
                                    );
                            let result = game
                                .test_with_draw_context(lp, &mut tight, |ctx| ctx.entity(&zombie));
                            assert_eq!(result, Ok(()));
                            assert!(!tight.test_additive());
                            assert_eq!(tagged(tight.test_vertices()), 0);
                            assert_eq!(game.entity_batch_reserved_quads(), reserved);

                            // A renderer that nests the dragon, then the entity's added layer, at a
                            // budget the dragon and its additive copies fill exactly: the dragon's
                            // reservation reaches the layer, whose quad is refused, and the dragon
                            // drawn first stays whole.
                            let room = alone.len() / 4 + dragon_eyes / 4;
                            let mut exact =
                                crate::game::client_side::native_block_entity_draw::tests::draw()
                                    .with_quad_budget(
                                        EntityQuadCapacity::default_device(),
                                        most - room,
                                    );
                            let pig = GuiEntity::kind("minecraft:pig");
                            let result =
                                game.test_with_draw_context(lp, &mut exact, |ctx| ctx.entity(&pig));
                            assert_eq!(result, Ok(()));
                            assert_eq!(pig_dragons.lock().unwrap().last(), Some(&Ok(())));
                            assert_eq!(
                                pig_layer_calls.load(Ordering::Relaxed),
                                1,
                                "the layer is asked"
                            );
                            assert!(exact.test_additive(), "the dragon's eyes are held");
                            // The layer's quad taken would leave one quad too many: the whole
                            // entity would be left out, or hold the dragon and the quad.
                            let kept_vertices = exact.test_into_vertices_raw();
                            assert_eq!(
                                kept_vertices.len(),
                                alone.len(),
                                "the dragon whole, the layer's quad refused"
                            );
                            assert_eq!(tagged(&kept_vertices), dragon_eyes);
                            crate::game::native_block_entity_draw::route_additive_pass(
                                &mut [],
                                &mut Vec::new(),
                            );
                        }
                        // Back to a frame with nothing waiting to move.
                        crate::game::native_block_entity_draw::route_additive_pass(
                            &mut [],
                            &mut Vec::new(),
                        );

                        // A block entity that keeps its geometry and draws a dragon is submitted
                        // again each frame (its eyes move to the additive pass every frame); one
                        // that draws a zombie (whose renderer draws no dragon here) is kept and
                        // submitted once.
                        mode.store(DRAWS, Ordering::Relaxed);
                        let registry = &game.common.pack.assets.registry;
                        let stone = registry.default_state("minecraft:stone").unwrap();
                        let dirt = registry.default_state("minecraft:dirt").unwrap();
                        for (pos, name) in [
                            ([4, 64, 8], "nesting:keeps_a_dragon"),
                            ([6, 64, 8], "nesting:keeps_a_zombie"),
                        ] {
                            lp.common.lv.world.block_entities.insert(
                                (pos[0], pos[1], pos[2]),
                                sunrise_level::containers::BlockEntity::Mod(Box::new(
                                    sunrise_level::containers::ModBlockEntity::new(
                                        name.into(),
                                        Default::default(),
                                    ),
                                )),
                            );
                        }
                        let blocks = [([4, 64, 8], stone.0), ([6, 64, 8], dirt.0)];
                        let camera = DVec3::new(5.0, 65.0, 4.0);
                        {
                            let _routed =
                                crate::game::native_block_entity_draw::AdditivePassRouted::enter();
                            for _ in 0..2 {
                                let mut out = Vec::new();
                                game.mod_block_entity_geometry_with_view(
                                    lp,
                                    blocks.iter().map(|b| (b, true)),
                                    camera,
                                    0.0,
                                    None,
                                    &mut out,
                                );
                                assert!(out.iter().any(|v| v.layer & ADDITIVE_PASS != 0));
                                crate::game::native_block_entity_draw::route_additive_pass(
                                    &mut out,
                                    &mut Vec::new(),
                                );
                            }
                        }
                        assert_eq!(
                            kept[0].load(Ordering::Relaxed),
                            2,
                            "the dragon's draw not kept"
                        );
                        assert_eq!(kept[1].load(Ordering::Relaxed), 1, "the zombie's draw kept");
                        // A dragon left out of a crowded frame is not kept: a roomy one draws it.
                        {
                            let _routed =
                                crate::game::native_block_entity_draw::AdditivePassRouted::enter();
                            let most = EntityQuadCapacity::default_device().max_quads();
                            for (reserved, fits) in [(most - 1, false), (0, true)] {
                                game.client.frame_batch_reserved_quads.set(reserved);
                                let mut out = Vec::new();
                                game.mod_block_entity_geometry_with_view(
                                    lp,
                                    blocks.iter().take(1).map(|b| (b, true)),
                                    camera,
                                    0.0,
                                    None,
                                    &mut out,
                                );
                                let eyes = out.iter().any(|v| v.layer & ADDITIVE_PASS != 0);
                                assert_eq!(eyes, fits, "reserved {reserved}");
                                crate::game::native_block_entity_draw::route_additive_pass(
                                    &mut out,
                                    &mut Vec::new(),
                                );
                            }
                        }
                        assert_eq!(kept[0].load(Ordering::Relaxed), 4, "submitted both frames");
                        mode.store(DRAWS_A_DRAGON, Ordering::Relaxed);

                        // The world frame's own entity pass (`entity_geometry`): a client zombie whose
                        // renderer draws the dragon leaves the eyes in the frame's additive stream,
                        // untagged, and quads of no area in their place among the entities.
                        let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                        game.connect_local(lp, client, "WorldEntityFrameTest")
                            .unwrap();
                        let remote = game.client.remote.as_mut().unwrap();
                        remote.logged_in = true;
                        remote.entity_id = 7;
                        remote.profile = 42;
                        lp.common
                            .pl
                            .player
                            .set_live(sunrise_sim::motion::PlayerMotion::new(
                                game.common.motion,
                                Position::new(0.5, 64.0, 0.5),
                            ));
                        game.spawn_entity(lp, 21, "minecraft:zombie", [0.5, 64.0, 3.5], [0.0; 3]);
                        // Glowing (the server's shared flag, which a connected client goes by): its
                        // outline copy must leave the dragon's eyes out (`RenderTypes.eyes` sets no
                        // outline).
                        let set_flags = |game: &mut crate::game::ClientGame<'_>,
                                         lp: &mut crate::game::ClientTurn,
                                         flags: i8| {
                            use sunrise_protocol::{
                                entity_data::{Value, serializer},
                                packets::play::{self, Clientbound},
                            };
                            game.handle_packet(
                                lp,
                                Clientbound::SetEntityData(play::SetEntityData {
                                    id: 21,
                                    values: vec![(0, serializer::BYTE, Value::Byte(flags))],
                                }),
                            )
                            .unwrap();
                        };
                        set_flags(game, lp, 0x40);
                        game.client.glowing_vertices.get_mut().clear();
                        let mut additive = Vec::new();
                        let (entities, _, _, _) = game.entity_geometry(
                            lp,
                            DVec3::new(0.5, 65.62, 0.5),
                            0.0,
                            None,
                            Vec::new(),
                            &mut additive,
                        );
                        // The world draws the zombie itself, outside the drawing stack, so its
                        // renderer's zombie draws once more before one is refused: two dragons.
                        let eyes = additive.iter().filter(|v| v.layer & 0xffff == 2).count();
                        assert_eq!(
                            eyes,
                            2 * dragon_eyes,
                            "the dragons' eyes in the additive stream"
                        );
                        assert!(
                            entities
                                .iter()
                                .chain(&additive)
                                .all(|v| v.layer & ADDITIVE_PASS == 0),
                            "no quad keeps the bit"
                        );
                        let flat = entities
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .filter(|q| q.iter().all(|v| v.pos == q[0].pos))
                            .count();
                        assert_eq!(flat * 4, eyes, "each moved quad keeps its place");
                        // Only the zombie's own draw is outlined: the renderer's two quads. The
                        // entities it nests (the cow, the zombie, the dragon) take their own outline
                        // colour, none: `LivingEntityRenderer.submit` submits each model with its own
                        // render state's `outlineColor`.
                        let glowing = game.client.glowing_vertices.get_mut();
                        assert_eq!(
                            glowing.len(),
                            8,
                            "the zombie is outlined, not what it nests"
                        );
                        assert!(
                            glowing
                                .iter()
                                .all(|v| v.layer & ADDITIVE_PASS == 0 && v.layer & 0xffff != 2),
                            "no eye in the outline"
                        );

                        // Invisible as well: drawn only as its outline (`getRenderType`). Its draw,
                        // the dragons' eyes with it, is dropped before the frame moves them, and its
                        // outline is still its own 8 vertices.
                        set_flags(game, lp, 0x60);
                        game.client.glowing_vertices.get_mut().clear();
                        let mut additive = Vec::new();
                        let (entities, _, _, _) = game.entity_geometry(
                            lp,
                            DVec3::new(0.5, 65.62, 0.5),
                            0.0,
                            None,
                            Vec::new(),
                            &mut additive,
                        );
                        assert!(
                            additive.is_empty(),
                            "no eye of a body drawn only as its outline"
                        );
                        assert_eq!(game.client.glowing_vertices.get_mut().len(), 8);
                        drop(entities);

                        // A renderer that nests a cow and then fails is rolled back with the cow, and
                        // the zombie draws its own model: the cow's range is forgotten with it, so the
                        // outline is the whole fallback model, as a world draw of the same zombie
                        // makes it.
                        mode.store(FAILS, Ordering::Relaxed);
                        let (result, fallback) = drawn_in_world(game, lp, &zombie, Mat4::IDENTITY);
                        assert_eq!(result, Ok(()));
                        assert!(!fallback.is_empty());
                        // Call the replacement directly, outside an enclosing `entity` call,
                        // and inspect the reservations before the world pass resets them.
                        {
                            let _routed =
                                crate::game::native_block_entity_draw::AdditivePassRouted::enter();
                            let (base, mob, synced) = game
                                .new_gui_entity("minecraft:zombie", &Compound::new())
                                .unwrap();
                            let pose = drawn_pose(&mob);
                            let old = LivePose::new(base.position(), 0.0, 0.0).old_living();
                            let reserved = game.entity_batch_reserved_quads();
                            let mut failed = Vec::new();
                            assert!(!game.mod_living_renderer_geometry_with_state(
                                lp,
                                &mob,
                                &base,
                                old,
                                synced.read(),
                                u32::MAX,
                                &pose,
                                0.0,
                                DVec3::ZERO,
                                None,
                                WORLD_LIGHT,
                                false,
                                None,
                                &mut failed,
                            ));
                            assert_eq!(dragons.lock().unwrap().last(), Some(&Ok(())));
                            assert!(failed.is_empty());
                            assert_eq!(game.entity_batch_reserved_quads(), reserved);
                        }
                        set_flags(game, lp, 0x40);
                        game.client.glowing_vertices.get_mut().clear();
                        let mut additive = Vec::new();
                        game.entity_geometry(
                            lp,
                            DVec3::new(0.5, 65.62, 0.5),
                            0.0,
                            None,
                            Vec::new(),
                            &mut additive,
                        );
                        assert_eq!(
                            game.client.glowing_vertices.get_mut().len(),
                            fallback.len(),
                            "the fallback model outlined whole"
                        );
                    })
                },
            );
        });
    }

    #[test]
    fn the_cursor_turns_the_entity_as_follows_mouse_does() {
        // The cursor on the centre: facing the viewer, untilted.
        assert_eq!(
            turn(GuiEntityLook::At([50.0, 60.0]), [50.0, 60.0]),
            (180.0, 180.0, 0.0, 0.0)
        );
        // Left of the centre: atan(40 / 40) = pi/4, body 20 of it, head 40.
        let (body, head, pitch, tilt) = turn(GuiEntityLook::At([10.0, 60.0]), [50.0, 60.0]);
        let quarter = std::f32::consts::FRAC_PI_4;
        assert_eq!(
            (body, head),
            (180.0 + quarter * 20.0, 180.0 + quarter * 40.0)
        );
        assert_eq!((pitch, tilt), (0.0, 0.0));
        // Above: the head pitches up (negative) and the whole entity tilts.
        let (_, _, pitch, tilt) = turn(GuiEntityLook::At([50.0, 20.0]), [50.0, 60.0]);
        assert_eq!((pitch, tilt), (-quarter * 20.0, quarter * 20.0));
        let fixed = turn(
            GuiEntityLook::Turned {
                yaw: 30.0,
                pitch: 10.0,
            },
            [0.0; 2],
        );
        assert_eq!(fixed, (210.0, 210.0, 10.0, 0.0));
    }

    #[test]
    fn faces_looking_away_are_culled_and_the_rest_sorted_far_to_near() {
        // Two faces towards the viewer at z 1 and 2, and one facing away whose
        // render type culls (an `entityCutoutCull` model's, `SHADED_CULL_W`).
        let cull = sunrise_client_render::mesher::SHADED_CULL_W;
        let mut verts = Vec::new();
        verts.extend(face(2.0, cull, 0.0, false));
        verts.extend(face(1.0, cull, 0.0, false));
        verts.extend(face(0.0, cull, 0.0, true));
        let mut quads = Vec::new();
        seen_quads::<true>(&verts, Mat4::IDENTITY, &mut quads);
        let depths: Vec<f32> = quads.iter().map(|q| q.0).collect();
        assert_eq!(depths.len(), 2, "{depths:?}");
        assert!(depths[0] < depths[1]);
    }

    /// A living model's faces draw both sides (`entityCutoutNoCull`, normal w
    /// -127), as in the world: a chicken's legs are painted on faces that look
    /// away. Such a face is kept and wound towards the viewer.
    #[test]
    fn no_cull_faces_looking_away_are_kept_and_turned_to_the_viewer() {
        let mut quads = Vec::new();
        seen_quads::<true>(&face(0.0, -127, 0.5, true), Mat4::IDENTITY, &mut quads);
        assert_eq!(quads.len(), 1);
        let p = quads[0].1.map(Vec3::from_array);
        assert!(
            (p[1] - p[0]).cross(p[2] - p[0]).z < 0.0,
            "wound towards the viewer"
        );
        // A face the model culls still goes.
        let cull = sunrise_client_render::mesher::SHADED_CULL_W;
        seen_quads::<true>(&face(0.0, cull, 0.5, true), Mat4::IDENTITY, &mut quads);
        assert!(quads.is_empty());
    }

    /// A layer drawn again over the same faces (a villager's clothes over its
    /// body) has the same depth: it must stay after them so the depth test
    /// (LessEqual) shows it, whatever the sort meets.
    #[test]
    fn coplanar_layers_keep_their_draw_order() {
        let mut verts = Vec::new();
        for layer in 0..48 {
            verts.extend(face(1.0, -127, layer as f32, false));
        }
        let mut quads = Vec::new();
        seen_quads::<true>(&verts, Mat4::IDENTITY, &mut quads);
        let order: Vec<f32> = quads.iter().map(|q| q.2[0][0]).collect();
        assert_eq!(order, (0..48).map(|l| l as f32).collect::<Vec<_>>());
    }

    #[test]
    fn unshaded_seen_quads_retain_vertex_color() {
        let mut shaded = Vec::new();
        let mut unshaded = Vec::new();
        let quad = face(0.0, -127, 0.5, false);
        seen_quads::<true>(&quad, Mat4::IDENTITY, &mut shaded);
        seen_quads::<false>(&quad, Mat4::IDENTITY, &mut unshaded);
        assert_eq!(unshaded.len(), 1);
        assert_eq!(unshaded[0].3, 0xFFFF_FFFF);
        assert_ne!(shaded[0].3, 0xFFFF_FFFF);
    }

    #[test]
    fn views_that_cant_be_drawn_are_refused() {
        let look = GuiEntityLook::At([0.0; 2]);
        assert!(GuiEntityView::new([0.0, 0.0, 50.0, 70.0], 30.0, 0.0625, look).is_drawable());
        assert!(!GuiEntityView::new([0.0, 0.0, 0.0, 70.0], 30.0, 0.0, look).is_drawable());
        assert!(!GuiEntityView::new([0.0, 0.0, 50.0, 70.0], 0.0, 0.0, look).is_drawable());
        assert!(!GuiEntityView::new([0.0, 0.0, 50.0, 70.0], 30.0, f32::NAN, look).is_drawable());
        let nan = GuiEntityLook::Turned {
            yaw: f32::INFINITY,
            pitch: 0.0,
        };
        assert!(!GuiEntityView::new([0.0, 0.0, 50.0, 70.0], 30.0, 0.0, nan).is_drawable());
    }

    fn part_vertex_range(root: &sunrise_client::mobs::Part, name: &str) -> std::ops::Range<usize> {
        fn walk(
            part: &sunrise_client::mobs::Part,
            name: &str,
            cursor: &mut usize,
        ) -> Option<std::ops::Range<usize>> {
            let start = *cursor;
            *cursor += part.polygons.len() * 4;
            let mut found = None;
            for child in &part.children {
                if let Some(range) = walk(child, name, cursor) {
                    found = Some(range);
                }
            }
            if part.name == name {
                return Some(start..*cursor);
            }
            found
        }
        walk(root, name, &mut 0).expect("dragon model part")
    }

    /// #7422: `GuiEntity::existing(<local player>)` draws the player wearing and holding what it
    /// does, as the inventory's preview and `EntityRenderDispatcher.render` do: the copy carries
    /// the worn armour and the held items, which add their geometry. The shared model itself
    /// stays as it was.
    #[test]
    #[ignore = "daily"]
    fn the_local_player_on_a_screen_wears_and_holds_its_equipment() {
        use sunrise_items::items::ItemStack;
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                let mut player =
                    sunrise_sim::motion::PlayerMotion::new(game.common.motion, Position::ZERO);
                // A local player always has an entity id; the screen copy draws with it.
                player.entity_id = 7;
                lp.common.pl.player.set_live(player);
                game.ensure_player_model(lp);
                let drawn = |game: &crate::game::ClientGame<'_>,
                             lp: &crate::game::ClientTurn,
                             (base, mob, synced, wire, pose): &(
                    EntityBase,
                    Mob,
                    MobSyncedWork,
                    u32,
                    OwnedPose,
                )| {
                    let mut out = Vec::new();
                    let old = still_old(base, (mob.body_yaw, mob.head_yaw, base.pitch, 0.0));
                    game.gui_entity_geometry(
                        lp,
                        mob,
                        base,
                        old,
                        synced.read(),
                        *wire,
                        pose,
                        &mut out,
                    );
                    out.len()
                };
                let bare = game.existing_gui_mob(lp, Target::Player).unwrap();
                let bare_vertices = drawn(game, lp, &bare);
                assert!(bare.1.equipment_stacks()[4].is_none());

                lp.common.pl.armor[0] = Some(ItemStack::new("minecraft:iron_helmet", 1));
                lp.common.pl.armor[1] = Some(ItemStack::new("minecraft:iron_chestplate", 1));
                *game.common.held_mut(&mut lp.common) =
                    Some(ItemStack::new("minecraft:iron_sword", 1));
                let dressed = game.existing_gui_mob(lp, Target::Player).unwrap();
                let worn = dressed.1.equipment_stacks();
                let item = |slot: usize| worn[slot].as_ref().map(|s| s.item.to_string());
                assert_eq!(
                    item(0).as_deref(),
                    Some("minecraft:iron_sword"),
                    "main hand"
                );
                assert_eq!(
                    item(4).as_deref(),
                    Some("minecraft:iron_chestplate"),
                    "chest"
                );
                assert_eq!(item(5).as_deref(), Some("minecraft:iron_helmet"), "head");
                assert!(
                    drawn(game, lp, &dressed) > bare_vertices,
                    "the armour and the held sword are drawn"
                );
                let model = game.client.player_model.as_ref().unwrap();
                assert!(
                    model.equipment_stacks()[4].is_none(),
                    "the model is left alone"
                );
            });
        });
    }

    /// The dragon uses a separate render path from the client's mob list (#6050).
    #[test]
    #[ignore = "daily"]
    fn a_screen_draws_the_ender_dragon_by_type() {
        use sunrise_client::hud::Blend;
        use sunrise_level::random_source::{record_seeds, replay_seeds};
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                let look = GuiEntityLook::At([50.0, 40.0]);
                let view = GuiEntityView::new([26.0, 8.0, 75.0, 78.0], 4.0, 0.0, look);
                let mut batch = HudBatch::scratch([320, 240]);
                let dragon = GuiEntity::kind(DRAGON);
                assert_eq!(
                    game.native_draw_entity(lp, &mut batch, &dragon, view),
                    Ok(())
                );
                // Body draws in the depth pass; eyes follow in the depth-tested additive run unshaded.
                let runs = batch.runs();
                assert_eq!(
                    runs.len(),
                    2,
                    "expected body depth + additive eyes runs: {runs:?}"
                );
                let (body_range, Blend::Depth(body_clip)) = runs[0].clone() else {
                    panic!("expected Depth body run, got {:?}", runs[0]);
                };
                let (eyes_range, Blend::DepthGlint(eyes_clip)) = runs[1].clone() else {
                    panic!("expected DepthGlint additive eyes run, got {:?}", runs[1]);
                };
                assert_eq!(body_clip, eyes_clip);
                assert!(!body_range.is_empty());
                assert!(!eyes_range.is_empty());
                assert_eq!(body_range.end, eyes_range.start);
                let body_verts =
                    &batch.vertices[body_range.start as usize..body_range.end as usize];
                let eye_verts = &batch.vertices[eyes_range.start as usize..eyes_range.end as usize];
                assert!(
                    eye_verts
                        .iter()
                        .all(|v| v.color == 0xFFFF_FFFF && v.uv[0] < 2.0),
                    "eyes keep unshaded full-bright color and normal atlas UVs"
                );
                assert!(
                    body_verts.iter().any(|v| v.color != 0xFFFF_FFFF),
                    "body keeps ENTITY_IN_UI directional shading"
                );

                // Repeated by-type draws consume no process-wide entity seeds.
                let ((), seeds) = record_seeds(|| {
                    for _ in 0..3 {
                        assert_eq!(
                            game.native_draw_entity(lp, &mut batch, &dragon, view),
                            Ok(())
                        );
                    }
                });
                replay_seeds(seeds.clone(), || {});
                assert!(
                    seeds.complete(),
                    "by-type dragon draws must not allocate entity seeds"
                );

                let mut other = Compound::new();
                other.insert("id".into(), Tag::String("minecraft:zombie".into()));
                let mut refused = HudBatch::scratch([320, 240]);
                assert_eq!(
                    game.native_draw_entity(
                        lp,
                        &mut refused,
                        &GuiEntity::with_data(DRAGON, other),
                        view
                    ),
                    Err(GuiEntityError::BadData)
                );
                assert!(refused.vertices.is_empty());

                // Vanilla's default Hover phase sits, and the preview discards the saved position.
                let model = game.client.dragon_model.as_ref().expect("dragon model");
                let head_range = part_vertex_range(model, "head");
                let neck_range = part_vertex_range(model, "neck2");
                let body_part_range = part_vertex_range(model, "body");
                let mut flying_nbt = Compound::new();
                flying_nbt.insert("DragonPhase".into(), Tag::Int(0));
                let mut sitting_nbt = Compound::new();
                sitting_nbt.insert("DragonPhase".into(), Tag::Int(5));
                let mut sitting_pos_nbt = sitting_nbt.clone();
                sitting_pos_nbt.insert(
                    "Pos".into(),
                    Tag::List(vec![
                        Tag::Double(100.0_f64.to_bits()),
                        Tag::Double(200.0_f64.to_bits()),
                        Tag::Double(300.0_f64.to_bits()),
                    ]),
                );
                let straight = GuiDragonLook::default();
                let (mut fly_verts, mut fly_eyes) = (Vec::new(), Vec::new());
                let (mut sit_verts, mut sit_eyes) = (Vec::new(), Vec::new());
                game.gui_dragon_geometry(
                    lp,
                    DragonPreview::from_nbt(&flying_nbt),
                    straight,
                    &mut fly_verts,
                    &mut fly_eyes,
                );
                game.gui_dragon_geometry(
                    lp,
                    DragonPreview::from_nbt(&sitting_nbt),
                    straight,
                    &mut sit_verts,
                    &mut sit_eyes,
                );
                let pos_slice = |v: &[Vertex], r: &std::ops::Range<usize>| -> Vec<[u32; 3]> {
                    v[r.clone()]
                        .iter()
                        .map(|v| v.pos.map(f32::to_bits))
                        .collect()
                };
                assert_ne!(
                    pos_slice(&fly_verts, &neck_range),
                    pos_slice(&sit_verts, &neck_range),
                    "sitting DragonPhase:5 changes neck geometry relative to flying DragonPhase:0"
                );
                assert_eq!(
                    pos_slice(&fly_verts, &body_part_range),
                    pos_slice(&sit_verts, &body_part_range),
                    "sitting phase leaves body vertices unchanged"
                );
                let flat_view = GuiEntityView::new(
                    view.rect,
                    4.0,
                    0.0,
                    GuiEntityLook::Turned {
                        yaw: 0.0,
                        pitch: 0.0,
                    },
                );
                let batch_positions = |entity: &GuiEntity, v: GuiEntityView| -> Vec<[u32; 2]> {
                    let mut b = HudBatch::scratch([320, 240]);
                    assert_eq!(game.native_draw_entity(lp, &mut b, entity, v), Ok(()));
                    b.vertices
                        .iter()
                        .map(|vt| vt.pos.map(f32::to_bits))
                        .collect()
                };
                let fly_batch =
                    batch_positions(&GuiEntity::with_data(DRAGON, flying_nbt), flat_view);
                let sit_batch =
                    batch_positions(&GuiEntity::with_data(DRAGON, sitting_nbt), flat_view);
                let sit_pos_batch =
                    batch_positions(&GuiEntity::with_data(DRAGON, sitting_pos_nbt), flat_view);
                let hover_batch = batch_positions(&dragon, flat_view);
                assert_ne!(fly_batch, sit_batch);
                assert_eq!(sit_batch, sit_pos_batch, "saved Pos is discarded");
                assert_eq!(
                    hover_batch, sit_batch,
                    "default Hover phase is sitting in vanilla DragonHoverPhase"
                );

                // Changing only Turned.pitch moves the head vertices and leaves body vertices in place.
                let pitched_view = GuiEntityView::new(
                    view.rect,
                    4.0,
                    0.0,
                    GuiEntityLook::Turned {
                        yaw: 0.0,
                        pitch: 30.0,
                    },
                );
                let (mut pitched_verts, mut pitched_eyes) = (Vec::new(), Vec::new());
                game.gui_dragon_geometry(
                    lp,
                    DragonPreview::from_nbt(&Compound::new()),
                    GuiDragonLook {
                        body_yaw: 0.0,
                        head_yaw: 0.0,
                        head_pitch: 30.0,
                    },
                    &mut pitched_verts,
                    &mut pitched_eyes,
                );
                assert_ne!(
                    pos_slice(&sit_verts, &head_range),
                    pos_slice(&pitched_verts, &head_range),
                    "head pitch moves head vertices"
                );
                assert_eq!(
                    pos_slice(&sit_verts, &body_part_range),
                    pos_slice(&pitched_verts, &body_part_range),
                    "head pitch leaves body vertices in place"
                );
                let pitched_batch = batch_positions(&dragon, pitched_view);
                assert_ne!(hover_batch, pitched_batch);

                // Logged-in client fixture: parent dragon draws, part returns NoEntity, removed parent returns NoEntity.
                let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                game.connect_local(lp, client, "GuiDragonTest").unwrap();
                let remote = game.client.remote.as_mut().unwrap();
                remote.logged_in = true;
                remote.entity_id = 7;
                remote.profile = 42;
                lp.common
                    .pl
                    .player
                    .set_live(sunrise_sim::motion::PlayerMotion::new(
                        game.common.motion,
                        Position::ZERO,
                    ));
                game.spawn_entity(lp, 15, DRAGON, [0.0; 3], [0.0; 3]);
                let tracked = game.entity(lp, 15).expect("tracked dragon handle");
                let part = game.entity(lp, 16).expect("dragon part handle");
                let mut existing_batch = HudBatch::scratch([320, 240]);
                assert_eq!(
                    game.native_draw_entity(
                        lp,
                        &mut existing_batch,
                        &GuiEntity::existing(tracked),
                        view
                    ),
                    Ok(())
                );
                assert!(!existing_batch.vertices.is_empty());
                let mut refused_part = HudBatch::scratch([320, 240]);
                assert_eq!(
                    game.native_draw_entity(
                        lp,
                        &mut refused_part,
                        &GuiEntity::existing(part),
                        view
                    ),
                    Err(GuiEntityError::NoEntity)
                );
                assert!(refused_part.vertices.is_empty());
                game.remove_entity(lp, 15);
                let mut refused_gone = HudBatch::scratch([320, 240]);
                assert_eq!(
                    game.native_draw_entity(
                        lp,
                        &mut refused_gone,
                        &GuiEntity::existing(tracked),
                        view
                    ),
                    Err(GuiEntityError::NoEntity)
                );
                assert!(refused_gone.vertices.is_empty());
            });
        });
    }
}
