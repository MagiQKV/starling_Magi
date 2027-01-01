//! Server text displays: metadata, interpolation, billboard transforms and world text.
use super::replicas::{DisplayLatches, LivePose, ReplicaColumn, ReplicaId};
use crate::game::ClientGame;
use sunrise_assets::item_model::DisplayContext;
use sunrise_client::{
    display_render::{self, CachedQuads, TextDisplayData},
    gfx::{
        TEXT_POLYGON_OFFSET_OVERLAY, TEXT_POLYGON_OFFSET_SOLID_OVERLAY, TRANSLUCENT_DRAW_FLIP,
        TRANSLUCENT_GLINT_ITEM_OVERLAY, TRANSLUCENT_ITEM_OVERLAY,
    },
    mesher::Vertex,
};
use sunrise_core::geometry::Vec3;
use sunrise_core::nbt::{Tag, clone_tag};
use sunrise_game_data::text::Text;
use sunrise_items::items::{ItemStack, Items};
use sunrise_sim::store::{
    base::EntityBase,
    cold::ColdBase,
    entity_store::{DisplayBody, FamilyBody},
    key::EntityKey,
    occupant::ClientOccupant,
};
use sunrise_world::{
    linear_interpolation::LinearInterpolation,
    registry::{BlockRegistry, BlockStateId},
    stepped_interpolation::{PosRot, Start},
};

/// What a display shows besides its transformation: its text, a block state (`BlockDisplay`) or an item and how it is displayed (`ItemDisplay`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shows {
    Text,
    Block,
    Item,
}

impl Shows {
    pub(in crate::game) fn from_kind(kind: &str) -> Option<Self> {
        match kind {
            "minecraft:text_display" => Some(Self::Text),
            "minecraft:block_display" => Some(Self::Block),
            "minecraft:item_display" => Some(Self::Item),
            _ => None,
        }
    }

    /// The display's entity type, as the tick hooks name it.
    pub(in crate::game::client_side) fn kind(self) -> &'static str {
        match self {
            Self::Text => "minecraft:text_display",
            Self::Block => "minecraft:block_display",
            Self::Item => "minecraft:item_display",
        }
    }
}

/// A display's client render state: what the last latched tick committed and what frames read. Its pose lives in the store base and `LivePose`, its synced values in `DisplayBody`.
pub struct DisplayRender {
    pub(in crate::game) shows: Shows,
    /// `updateStartTick`, `updateInterpolationDuration` and `updateRenderState`, waiting for the next tick.
    pub(in crate::game) latches: DisplayLatches,
    pub from: TextDisplayData,
    pub shown: TextDisplayData,
    /// True when the committed render state uses interpolated (`from -> shown`) rather than constant (`shown`).
    pub(in crate::game) interpolated: bool,
    /// Committed sub-state updated only by a latched render state (`updateRenderSubState`).
    pub(in crate::game) shown_block: Option<BlockStateId>,
    pub(in crate::game) shown_item: Option<ItemStack>,
    pub(in crate::game) shown_item_display: u8,
    /// `Display.renderState != null`: false until the first tick after a render-state sync.
    pub(in crate::game) render_state_ready: bool,
    /// `Display.lastProgress`: the progress the last drawn frame evaluated (untouched when culled or while `duration <= 0`).
    pub last_progress: f32,
    /// Local text geometry from the last visited frame; world poses do not invalidate `TextDisplay.clientDisplayCache` or the glyph vertices.
    pub(in crate::game) lines: Option<CachedQuads>,
    pub start: i64,
    pub(in crate::game) duration: i32,
}

/// The synced values a latched tick reads from the display's body.
pub struct DisplaySynced {
    pub data: TextDisplayData,
    pub block: Option<BlockStateId>,
    pub item: Option<ItemStack>,
    pub item_display: u8,
}

impl DisplayRender {
    pub fn new(shows: Shows) -> Self {
        Self {
            shows,
            latches: DisplayLatches::default(),
            from: TextDisplayData::default(),
            shown: TextDisplayData::default(),
            interpolated: false,
            shown_block: None,
            shown_item: None,
            shown_item_display: 0,
            render_state_ready: false,
            last_progress: 0.0,
            lines: None,
            // A duration > 0 without a start-tick update snaps to progress 1.0 from this `Integer.MIN_VALUE` start.
            start: i64::from(i32::MIN),
            duration: 0,
        }
    }

    /// Adds the latches a synced-data update raised; they wait for the display's next tick.
    pub fn latch(&mut self, latches: DisplayLatches) {
        self.latches.update_start_tick |= latches.update_start_tick;
        self.latches.update_interpolation_duration |= latches.update_interpolation_duration;
        self.latches.update_render_state |= latches.update_render_state;
    }

    pub fn eval_render_state(&self, progress: f32) -> TextDisplayData {
        if self.interpolated {
            self.shown.blend(&self.from, progress)
        } else {
            self.shown.clone()
        }
    }

    /// The transformation progress at `partial` for an `Entity.tickCount` of `tick_count`.
    pub fn progress(&self, tick_count: i32, partial: f32) -> f32 {
        if self.duration <= 0 {
            1.0
        } else {
            let elapsed = i64::from(tick_count) - self.start;
            ((elapsed as f32 + partial) / self.duration as f32).clamp(0.0, 1.0)
        }
    }

    /// `Display.calculateInterpolationProgress`: only updates `last_progress` when `duration > 0`.
    pub fn calculate_interpolation_progress(&mut self, tick_count: i32, partial: f32) -> f32 {
        if self.duration <= 0 {
            return 1.0;
        }
        let progress = self.progress(tick_count, partial);
        self.last_progress = progress;
        progress
    }

    /// The client half of a display's tick: the latched start tick, duration and render state take effect.
    pub fn tick(&mut self, tick_count: i32, synced: DisplaySynced) {
        let latches = std::mem::take(&mut self.latches);
        if latches.update_start_tick {
            // `Entity.tickCount` wraps as Java `int` before the sum widens to `long`.
            self.start = i64::from(tick_count.wrapping_add(synced.data.interpolation_delay));
        }
        if latches.update_interpolation_duration {
            self.duration = synced.data.interpolation_duration;
        }
        if latches.update_render_state {
            // A negative duration still interpolates: the check is `interpolationDuration != 0`.
            if self.duration != 0 && self.render_state_ready {
                self.from = self.eval_render_state(self.last_progress);
                self.interpolated = true;
            } else {
                self.from = synced.data.clone();
                self.interpolated = false;
            }
            self.shown = synced.data;
            self.shown_block = synced.block;
            self.shown_item = synced.item;
            self.shown_item_display = synced.item_display;
            self.render_state_ready = true;
        }
    }
}

/// One display's pose for one packet or tick: lent from the store base and its `LivePose`, written back whole.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayPose {
    pub position: glam::DVec3,
    /// `Entity.xo`, `yo`, `zo`.
    pub previous: glam::DVec3,
    /// `[yRot, xRot]`.
    pub rotation: [f32; 2],
    pub old_rotation: [f32; 2],
    pub linear: LinearInterpolation,
    /// The synced position and rotation interpolation length (id 10), raw and unclamped.
    pub teleport_duration: i32,
}

impl DisplayPose {
    fn pos_rot(&self) -> PosRot {
        PosRot {
            position: self.position.to_array(),
            yaw: self.rotation[0],
            pitch: self.rotation[1],
        }
    }

    /// `Entity.setYRot(float)`: stores raw finite yaw without `% 360.0`; discards non-finite.
    pub fn set_y_rot(&mut self, yaw: f32) {
        if yaw.is_finite() {
            self.rotation[0] = yaw;
        }
    }

    /// `Entity.setXRot(float)`: reduces `% 360.0` before clamping to `[-90, 90]`; discards non-finite.
    pub fn set_x_rot(&mut self, pitch: f32) {
        if pitch.is_finite() {
            self.rotation[1] = (pitch % 360.0).clamp(-90.0, 90.0);
        }
    }

    /// `Entity.setRot(float, float)`: reduces both yaw and pitch `% 360.0` before setters.
    pub fn set_rot(&mut self, yaw: f32, pitch: f32) {
        self.set_y_rot(yaw % 360.0);
        self.set_x_rot(pitch % 360.0);
    }

    /// `Entity.snapTo(double, double, double, float, float)`.
    pub fn snap_to(&mut self, pos: glam::DVec3, yaw: f32, pitch: f32) {
        self.position = pos;
        self.set_y_rot(yaw);
        self.set_x_rot(pitch);
        self.previous = self.position;
        self.old_rotation = self.rotation;
    }

    /// `AbstractInterpolationHandler.hasActiveInterpolation`.
    pub fn is_interpolating(&self) -> bool {
        self.linear.active()
    }

    /// `Entity.getClientPositionAndRotation`.
    pub fn client_pos_rot(&self) -> (glam::DVec3, [f32; 2]) {
        match self.linear.target() {
            Some(t) => (glam::DVec3::from(t.position), [t.yaw, t.pitch]),
            None => (self.position, self.rotation),
        }
    }

    /// `Entity.positionRider` through `setPos`: seats the display without cancelling active interpolation.
    pub fn ride(&mut self, at: glam::DVec3) {
        self.position = at;
    }

    /// The pose half of a client tick: `setOldPosAndRot`, then one linear interpolation step.
    pub fn tick(&mut self) {
        self.previous = self.position;
        self.old_rotation = self.rotation;
        // A display is sized 0 by 0, so no block shape stops its target.
        if let Some(at) = self.linear.step(self.pos_rot(), |_| true) {
            self.position = glam::DVec3::from(at.position);
            self.set_rot(at.yaw, at.pitch);
        }
    }

    /// `AbstractInterpolationHandler.interpolateTo` with the synced length; omitted parts resolve against the active target or the pose.
    pub fn move_to_opt(&mut self, position: Option<[f64; 3]>, rotation: Option<(f32, f32)>) {
        let Ok(steps) = u32::try_from(self.teleport_duration) else {
            self.start_without_steps(position, rotation);
            return;
        };
        self.linear.set_length(steps);
        if let Start::Snap(to) = self
            .linear
            .interpolate_to(self.pos_rot(), position, rotation)
        {
            self.snap_to(glam::DVec3::from(to.position), to.yaw, to.pitch);
        }
    }

    /// A negative length starts a target with no steps left: only an active move to the same pose goes on.
    fn start_without_steps(&mut self, position: Option<[f64; 3]>, rotation: Option<(f32, f32)>) {
        let same = self.linear.target().is_some_and(|t| {
            let end = position.unwrap_or(t.position);
            let (yaw, pitch) = rotation.unwrap_or((t.yaw, t.pitch));
            t.yaw == yaw
                && t.pitch == pitch
                && t.position.map(f64::to_bits) == end.map(f64::to_bits)
        });
        if !same {
            self.linear.cancel();
        }
    }

    pub fn move_to(&mut self, position: [f64; 3], rotation: Option<(f32, f32)>) {
        self.move_to_opt(Some(position), rotation);
    }

    /// `ClientPacketListener.handleEntityPositionSync`: checks `isTicking` and distance `> 4096` from current position. Returns whether the display is interpolating afterward.
    pub fn apply_position_sync(
        &mut self,
        position: [f64; 3],
        rotation: Option<(f32, f32)>,
        is_ticking: bool,
    ) -> bool {
        let to = glam::DVec3::from(position);
        let too_big = self.position.distance_squared(to) > 4096.0;
        if is_ticking && !too_big {
            self.move_to(position, rotation);
        } else {
            let (y, x) = rotation.unwrap_or((self.rotation[0], self.rotation[1]));
            self.snap_to(to, y, x);
        }
        self.is_interpolating()
    }

    /// `Entity.setValuesFromPositionPacket(change, relatives, interpolate = true)`: resolves relatives against `getClientPositionAndRotation`, checks `> 4096` from it, and on a non-interpolated jump resolves `oldPosition`/`yRotO`/`xRotO` independently. Returns `(resolved_position, interpolated)`.
    pub fn apply_teleport_packet(
        &mut self,
        position: [f64; 3],
        yaw: f32,
        pitch: f32,
        relatives: i32,
    ) -> ([f64; 3], bool) {
        use sunrise_protocol::packets::play::relative as rel;
        let resolve = |base_pos: glam::DVec3, base_rot: [f32; 2]| {
            let pick = |bit: i32, cur: f64, chg: f64| {
                if relatives & bit != 0 { cur + chg } else { chg }
            };
            let pos = glam::DVec3::new(
                pick(rel::X, base_pos.x, position[0]),
                pick(rel::Y, base_pos.y, position[1]),
                pick(rel::Z, base_pos.z, position[2]),
            );
            let y = if relatives & rel::Y_ROT != 0 {
                base_rot[0] + yaw
            } else {
                yaw
            };
            let x = clamp_pitch(if relatives & rel::X_ROT != 0 {
                base_rot[1] + pitch
            } else {
                pitch
            });
            (pos, y, x)
        };
        let (cur_pos, cur_rot) = self.client_pos_rot();
        let (new_pos, new_y, new_x) = resolve(cur_pos, cur_rot);
        let too_big = cur_pos.distance_squared(new_pos) > 4096.0;
        if !too_big {
            self.move_to(new_pos.to_array(), Some((new_y, new_x)));
            (new_pos.to_array(), true)
        } else {
            self.position = new_pos;
            self.set_y_rot(new_y);
            self.set_x_rot(new_x);
            let (old_pos, old_y, old_x) = resolve(self.previous, self.old_rotation);
            self.previous = old_pos;
            self.old_rotation = [old_y, old_x];
            (new_pos.to_array(), false)
        }
    }
}

/// One display as frames and packets read it: its store rows, live pose, synced body and render state.
#[derive(Clone, Copy)]
pub struct DisplayView<'a> {
    pub wire: i32,
    pub key: EntityKey,
    pub base: &'a EntityBase,
    pub cold: &'a ColdBase,
    pub pose: &'a LivePose,
    pub body: &'a DisplayBody,
    pub render: &'a DisplayRender,
}

impl DisplayView<'_> {
    pub fn shows(&self) -> Shows {
        self.render.shows
    }

    pub(in crate::game::client_side) fn kind(&self) -> &'static str {
        self.render.shows.kind()
    }

    pub fn position(&self) -> glam::DVec3 {
        glam::DVec3::from(self.base.position().components())
    }

    /// `Entity.xo`, `yo`, `zo`: where the display was when its tick began (`setOldPosAndRot`).
    pub fn previous_position(&self) -> glam::DVec3 {
        glam::DVec3::from(self.pose.old_pos.components())
    }

    /// `[yRot, xRot]`.
    pub fn rotation(&self) -> [f32; 2] {
        [self.base.yaw, self.base.pitch]
    }

    pub fn old_rotation(&self) -> [f32; 2] {
        [self.pose.old_yaw, self.pose.old_pitch]
    }

    pub fn rotation_at(&self, partial: f32) -> [f32; 2] {
        rotation_at(self.old_rotation(), self.rotation(), partial)
    }

    pub(in crate::game::client_side) fn render_position(&self, partial: f64) -> glam::DVec3 {
        lerp_dvec3(self.previous_position(), self.position(), partial)
    }

    /// `Display.shouldRenderAtSqrDistance`: strict `<`, uninterpolated position, live `view_range`.
    pub fn in_range(&self, camera: glam::DVec3, view_scale: f64) -> bool {
        in_view_range(
            self.position(),
            camera,
            self.body.display().data_view_range_id,
            view_scale,
        )
    }

    /// `Entity.noCulling` as `Display.updateCulling` leaves it for the live width and height.
    pub fn no_culling(&self) -> bool {
        let slots = self.body.display();
        display_render::no_culling(slots.data_width_id, slots.data_height_id)
    }

    /// `Display.cullingBoundingBox` at the display's position for the live width and height.
    pub fn culling_box(&self) -> (glam::DVec3, glam::DVec3) {
        let slots = self.body.display();
        display_render::culling_box(self.position(), slots.data_width_id, slots.data_height_id)
    }

    /// `Display.getInterpolatedBoundingBox(float)`.
    pub fn interpolated_bounding_box(&self, partial: f32) -> (glam::DVec3, glam::DVec3) {
        let (position, previous) = (self.position(), self.previous_position());
        let culling = self.culling_box();
        if previous == position {
            culling
        } else {
            let delta = lerp_dvec3(previous, position, f64::from(partial)) - position;
            (culling.0 + delta, culling.1 + delta)
        }
    }

    pub fn has_render_state(&self) -> bool {
        self.render.render_state_ready
    }

    pub fn custom_name(&self) -> Option<Text> {
        self.cold
            .custom_name()
            .map(sunrise_sim::entity_nbt::name_text)
    }

    pub fn custom_name_visible(&self) -> bool {
        self.base.synced().custom_name_visible()
    }

    /// `Entity.DATA_SHARED_FLAGS_ID` (id 0): bit 0 = on fire, bit 1 = shift/discrete, bit 5 = invisible, bit 6 = glowing.
    fn shared_flags(&self) -> u8 {
        self.base.synced().shared_flags
    }

    pub(in crate::game::client_side) fn is_discrete(&self) -> bool {
        self.shared_flags() & 0x02 != 0
    }

    pub(in crate::game::client_side) fn is_on_fire(&self) -> bool {
        self.shared_flags() & 0x01 != 0
    }

    pub(in crate::game::client_side) fn is_invisible(&self) -> bool {
        self.shared_flags() & 0x20 != 0
    }

    pub(in crate::game::client_side) fn is_glowing(&self) -> bool {
        self.shared_flags() & 0x40 != 0
    }

    /// The live glow colour override, -1 for none.
    pub fn glow_color(&self) -> i32 {
        self.body.display().data_glow_color_override_id
    }

    /// The transformation progress at `partial`.
    pub fn progress(&self, partial: f32) -> f32 {
        self.render.progress(self.pose.tick_count, partial)
    }

    /// `DisplayRenderer.getBlockLightLevel`/`getSkyLightLevel` as packed 8-bit `(sky << 4) | block`.
    pub(in crate::game::client_side) fn packed_light(
        &self,
        world: &sunrise_level::world::World,
        pos: glam::DVec3,
    ) -> u8 {
        let brightness = self.render.shown.brightness;
        if brightness == -1 {
            let mut world_light = world.light(
                pos.x.floor() as i32,
                pos.y.floor() as i32,
                pos.z.floor() as i32,
            );
            if self.is_on_fire() {
                world_light |= 0x0F;
            }
            world_light
        } else {
            let sky = (brightness as u32 >> 20) & 15;
            let block = (brightness as u32 >> 4) & 15;
            ((sky << 4) | block) as u8
        }
    }

    /// The casters this display adds to the shadow pass: its interpolated shadow radius and strength (`DisplayRenderer.getShadowRadius` and `DisplayRenderer.getShadowStrength`), suppressed before first tick or when invisible.
    pub fn shadow(&self, partial: f64) -> Option<(glam::DVec3, f32, f32)> {
        if !self.render.render_state_ready || self.is_invisible() {
            return None;
        }
        let d = self.render.eval_render_state(self.progress(partial as f32));
        (d.shadow_radius > 0.0).then_some((
            self.render_position(partial),
            d.shadow_radius,
            d.shadow_strength,
        ))
    }
}

/// Reusable frame scratch for sorting all `seeThrough` text submits (name tags, markers, and see-through text displays) together in one `TranslucentFeatureRenderPhase`.
#[derive(Default)]
pub struct SeeThroughCollector {
    pub(in crate::game) verts: Vec<Vertex>,
    pub(in crate::game) submits: Vec<(f32, usize, std::ops::Range<usize>)>,
}

impl SeeThroughCollector {
    pub fn clear(&mut self) {
        self.verts.clear();
        self.submits.clear();
    }
    pub(in crate::game::client_side) fn buffer_mut(&mut self) -> &mut Vec<Vertex> {
        &mut self.verts
    }
    pub(in crate::game::client_side) fn start(&self) -> usize {
        self.verts.len()
    }
    pub(in crate::game::client_side) fn finish(&mut self, start: usize, dist_sq: f32) {
        if self.verts.len() > start {
            let order = self.submits.len();
            self.submits.push((dist_sq, order, start..self.verts.len()));
        }
    }
    pub fn flush(&mut self, out: &mut Vec<Vertex>) {
        if self.submits.is_empty() {
            return;
        }
        // TranslucentFeatureRenderPhase: Floats.compare(d2, d1), stable on ties.
        self.submits
            .sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        for (_, _, range) in self.submits.drain(..) {
            out.extend_from_slice(&self.verts[range]);
        }
        self.verts.clear();
    }
}

/// `TranslucentSubmit.computeDistanceToCameraSq` (`Mth.lengthSquared(m30, m31, m32)`).
pub(in crate::game::client_side) fn submit_distance_sq(x: f32, y: f32, z: f32) -> f32 {
    x * x + y * y + z * z
}

/// Reusable frame scratch for `translucentBlocksAndItems` (`TranslucentFeatureRenderPhase`), sorting translucent block and item display submits far-to-near and marking feature-type boundaries with `TRANSLUCENT_DRAW_FLIP` so classic upload sorting never mixes draws.
#[derive(Default)]
pub(in crate::game) struct TranslucentDisplayCollector {
    pub(in crate::game) verts: Vec<Vertex>,
    pub(in crate::game) submits: Vec<(f32, usize, u8, std::ops::Range<usize>)>,
    pub(in crate::game) scratch: Vec<Vertex>,
}

impl TranslucentDisplayCollector {
    pub(in crate::game::client_side) fn clear(&mut self) {
        self.verts.clear();
        self.submits.clear();
        self.scratch.clear();
    }
    pub(in crate::game::client_side) fn push(
        &mut self,
        dist_sq: f32,
        feature: u8,
        range: std::ops::Range<usize>,
    ) {
        if !range.is_empty() {
            let order = self.submits.len();
            self.submits.push((dist_sq, order, feature, range));
        }
    }
    pub(in crate::game::client_side) fn flush(&mut self, out: &mut Vec<Vertex>) {
        if self.submits.is_empty() {
            return;
        }
        self.submits
            .sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let mut flip = 0u32;
        let mut prev_feature: Option<u8> = None;
        for (_, _, feature, range) in self.submits.drain(..) {
            if let Some(prev) = prev_feature
                && prev != feature
            {
                flip ^= TRANSLUCENT_DRAW_FLIP;
            }
            prev_feature = Some(feature);
            out.extend(self.verts[range].iter().map(|v| Vertex {
                layer: v.layer | flip,
                ..*v
            }));
        }
        self.verts.clear();
    }
}

/// `Mth.lerp(double, double, double)` applied per axis (`Vec3.lerp`), avoiding `glam::DVec3::lerp`'s `a * (1 - t) + b * t` 1-ULP drift.
pub(in crate::game::client_side) fn lerp_dvec3(
    start: glam::DVec3,
    end: glam::DVec3,
    delta: f64,
) -> glam::DVec3 {
    glam::DVec3::new(
        start.x + delta * (end.x - start.x),
        start.y + delta * (end.y - start.y),
        start.z + delta * (end.z - start.z),
    )
}

pub(in crate::game::client_side) use sunrise_core::mth::rot_lerp_f32 as rot_lerp;

/// `Math.clamp(value, -90.0F, 90.0F)` matching `PositionMoveRotation.calculateAbsolute` / `Entity.setXRot`.
pub(in crate::game::client_side) fn clamp_pitch(pitch: f32) -> f32 {
    if pitch.is_nan() {
        f32::NAN
    } else {
        pitch.clamp(-90.0, 90.0)
    }
}

/// `Entity.getYRot(float)` and `Entity.getXRot(float)`: exact stored value at `partial == 1.0`.
pub(in crate::game::client_side) fn rotation_at(
    old: [f32; 2],
    now: [f32; 2],
    partial: f32,
) -> [f32; 2] {
    if partial == 1.0 {
        now
    } else {
        [
            rot_lerp(partial, old[0], now[0]),
            old[1] + partial * (now[1] - old[1]),
        ]
    }
}

/// Strict `<` against the square of the view range in blocks, so a NaN range shows nothing.
pub(in crate::game::client_side) fn in_view_range(
    position: glam::DVec3,
    camera: glam::DVec3,
    view_range: f32,
    view_scale: f64,
) -> bool {
    let range = f64::from(view_range) * 64.0 * view_scale;
    (position - camera).length_squared() < range * range
}

#[cfg(feature = "client")]
impl ClientGame<'_> {
    /// The display under storage key `key`, with every row a frame reads.
    pub fn display_view(&self, key: EntityKey) -> Option<DisplayView<'_>> {
        let render = self.client.display_render.0.get(key)?;
        let store = &self.client.replica_store;
        let base = store.base(key)?;
        Some(DisplayView {
            wire: base.id.get() as i32,
            key,
            base,
            cold: store.cold(key)?,
            pose: self.client.replicas.live_pose(key)?,
            body: store.body(key).and_then(FamilyBody::display_body)?,
            render,
        })
    }

    /// The display under wire id `id`.
    pub fn display(&self, id: i32) -> Option<DisplayView<'_>> {
        self.display_view(self.client.replicas.key_by_wire_i32(id)?)
    }

    pub fn has_display(&self, id: i32) -> bool {
        self.display_key(id).is_some()
    }

    /// The storage key of display `id`, when the replica under it is a display.
    pub fn display_key(&self, id: i32) -> Option<EntityKey> {
        self.client
            .replicas
            .key_by_wire_i32(id)
            .filter(|&key| self.client.display_render.0.contains(key))
    }

    /// Every display in the client level's entity storage order: the replica store's lookup order.
    pub fn displays(&self) -> impl Iterator<Item = DisplayView<'_>> {
        let any = !self.client.display_render.0.is_empty();
        any.then(|| self.client.replica_store.view().iter_live_lookup_order())
            .into_iter()
            .flatten()
            .filter_map(move |(key, _)| self.display_view(key))
    }

    /// Display `id`'s render state, for tests and tools that drive one display.
    pub fn display_render_mut(&mut self, id: i32) -> Option<&mut DisplayRender> {
        let key = self.display_key(id)?;
        self.client.display_render.0.get_mut(key)
    }

    /// Joins a display's render state and its zero-length teleport handler to the replica under `key`.
    pub fn admit_display(&mut self, key: EntityKey, shows: Shows) {
        let Some(replica) = self
            .client
            .replicas
            .wire_of_key(key)
            .and_then(|wire| self.client.replicas.mint_by_wire(wire))
        else {
            return;
        };
        let _ = self.admit_display_for(replica, key, shows);
    }

    /// Validates an exact constructing display replica, installs its render state, and finishes `Display` placement.
    pub(in crate::game) fn admit_display_for(
        &mut self,
        replica: ReplicaId,
        key: EntityKey,
        shows: Shows,
    ) -> bool {
        if self.client.replicas.resolve_exact(replica) != Some(key)
            || !self.client.replicas.is_constructing(key)
        {
            return false;
        }
        self.client
            .display_render
            .0
            .insert(key, DisplayRender::new(shows));
        if let Err(err) =
            self.client
                .replicas
                .finish_placement_for(replica, key, ReplicaColumn::Display)
        {
            log::warn!("Sunrise: finish_placement_for(Display) failed: {err}");
            self.client.display_render.0.remove(key);
            return false;
        }
        if let Some(pose) = self.client.replicas.live_pose_mut(key) {
            pose.linear = Some(LinearInterpolation::new(0));
        }
        true
    }

    /// Drops display `id`'s render state; the replica itself retires through `retire_replica`.
    pub fn remove_display_render(&mut self, id: i32) -> Option<DisplayRender> {
        let key = self.client.replicas.key_by_wire_i32(id)?;
        self.client.display_render.0.remove(key)
    }

    /// Latches a synced-data update raised for display `key` until its next tick.
    pub fn latch_display(&mut self, key: EntityKey, latches: DisplayLatches) {
        if let Some(render) = self.client.display_render.0.get_mut(key) {
            render.latch(latches);
        }
    }

    /// Lends display `key`'s pose: the store base, the live pose and the synced teleport length.
    fn display_pose(&self, key: EntityKey) -> Option<DisplayPose> {
        if !self.client.display_render.0.contains(key) {
            return None;
        }
        let store = &self.client.replica_store;
        let base = store.base(key)?;
        let body = store.body(key).and_then(FamilyBody::display_body)?;
        let live = self.client.replicas.live_pose(key)?;
        Some(DisplayPose {
            position: glam::DVec3::from(base.position().components()),
            previous: glam::DVec3::from(live.old_pos.components()),
            rotation: [base.yaw, base.pitch],
            old_rotation: [live.old_yaw, live.old_pitch],
            linear: live.linear?,
            teleport_duration: body.display().data_pos_rot_interpolation_duration_id,
        })
    }

    /// Writes a lent pose back: position and rotation to the store base, the rest to the live pose.
    fn put_display_pose(&mut self, key: EntityKey, pose: &DisplayPose) {
        let at = Vec3::new(pose.position.x, pose.position.y, pose.position.z);
        let Some((was_at, was_yaw, was_pitch)) = self
            .client
            .replica_store
            .base(key)
            .map(|base| (base.position(), base.yaw, base.pitch))
        else {
            return;
        };
        let mut edit = self.client.replica_store.edit();
        if was_at.components().map(f64::to_bits) != at.components().map(f64::to_bits) {
            let _ = edit.set_position(ClientOccupant(key), at);
        }
        if (was_yaw.to_bits(), was_pitch.to_bits())
            != (pose.rotation[0].to_bits(), pose.rotation[1].to_bits())
            && let Some((mut actor, _)) = edit.turn_view(key)
        {
            actor.set_rotation(pose.rotation[0], pose.rotation[1]);
        }
        edit.commit();
        if let Some(live) = self.client.replicas.live_pose_mut(key) {
            live.old_pos = Vec3::new(pose.previous.x, pose.previous.y, pose.previous.z);
            [live.old_yaw, live.old_pitch] = pose.old_rotation;
            live.linear = Some(pose.linear);
        }
    }

    fn edit_display_pose<R>(
        &mut self,
        key: EntityKey,
        f: impl FnOnce(&mut DisplayPose) -> R,
    ) -> Option<R> {
        let mut pose = self.display_pose(key)?;
        let out = f(&mut pose);
        self.put_display_pose(key, &pose);
        Some(out)
    }

    /// Lends display `id`'s pose to `f` and writes it back.
    pub fn with_display_pose<R>(
        &mut self,
        id: i32,
        f: impl FnOnce(&mut DisplayPose) -> R,
    ) -> Option<R> {
        let key = self.display_key(id)?;
        self.edit_display_pose(key, f)
    }

    /// A move or teleport packet for display `id` (`AbstractInterpolationHandler.interpolateTo`).
    pub fn move_display(
        &mut self,
        id: i32,
        position: Option<[f64; 3]>,
        rotation: Option<(f32, f32)>,
    ) {
        self.with_display_pose(id, |pose| pose.move_to_opt(position, rotation));
    }

    /// `ClientPacketListener.handleEntityPositionSync` for displays; false when `id` is no display.
    pub(in crate::game) fn position_sync_display(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        position: [f64; 3],
        rotation: Option<(f32, f32)>,
    ) -> bool {
        let Some(at) = self.display(id).map(|d| d.position()) else {
            return false;
        };
        let is_ticking = self.is_display_ticking(lp, at);
        let interpolating = self.with_display_pose(id, |pose| {
            pose.apply_position_sync(position, rotation, is_ticking)
        }) == Some(true);
        if !interpolating {
            self.file_snapped_display(id);
        }
        if !interpolating && self.display_has_indirect_local_player(lp, id as u32) {
            self.seat_local_player_after_display_snap(lp);
        }
        true
    }

    /// `ClientPacketListener.handleTeleportEntity` for displays.
    pub(in crate::game::client_side) fn teleport_display(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        position: [f64; 3],
        yaw: f32,
        pitch: f32,
        relatives: i32,
    ) -> Option<[f64; 3]> {
        let (resolved, interpolated) = self.with_display_pose(id, |pose| {
            pose.apply_teleport_packet(position, yaw, pitch, relatives)
        })?;
        if !interpolated {
            self.file_snapped_display(id);
        }
        if !interpolated && self.display_has_indirect_local_player(lp, id as u32) {
            self.seat_local_player_after_display_snap(lp);
        }
        Some(resolved)
    }

    /// `Entity.positionRider` for a display passenger: `setPos` only, its interpolation left running.
    pub(in crate::game) fn ride_display(&mut self, key: EntityKey, at: glam::DVec3) {
        self.edit_display_pose(key, |pose| pose.ride(at));
    }

    /// A display a packet moved without interpolation changes section at once (`Entity.setPos` through the level callback), before its riders are seated.
    pub(in crate::game::client_side) fn file_snapped_display(&mut self, id: i32) {
        if let Some(at) = self.display(id).map(|d| d.position()) {
            self.pick_section_move(id as u32, at.to_array());
        }
    }

    /// Re-seats the local player and snaps `previous_position` after a non-interpolated vehicle snap (`handleEntityPositionSync` / `handleTeleportEntity`).
    pub(in crate::game::client_side) fn seat_local_player_after_display_snap(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        self.client_position_riders(lp);
        if let Some(id) = self.local_vehicle()
            && let Some(seat) = self.seat_local_on_vehicle(lp, id, None, true)
            && let Some(rider) = lp.common.pl.player.as_ref().map(|p| p.entity_id as u32)
        {
            self.pick_section_move(rider, seat.components());
        }
    }

    /// Seats the local player on `vehicle`'s passenger point (`Entity.positionRider`): `lag` is how far that point trailed last tick, and a `teleport` leaves no previous seat.
    pub(in crate::game) fn seat_local_on_vehicle(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        vehicle: u32,
        lag: Option<glam::DVec3>,
        teleport: bool,
    ) -> Option<Vec3> {
        // LOOKUP
        let index = sunrise_level::fast_hash::FxHashMap::default();
        let at = self.client_passenger_riding_position(lp, vehicle, None, None, &index)?;
        let rider = lp.common.pl.player.as_ref()?.entity_id as u32;
        let (seat, previous) = match self.remote_rider_position_override(lp, vehicle, rider) {
            Some(seat) => (seat, None),
            None => {
                let p = lp.common.pl.player.as_ref()?;
                let scale =
                    p.dimensions.width / sunrise_sim::pose::Pose::Standing.dimensions(1.0).width;
                let before = at + lag.unwrap_or_default();
                let (seat, previous) =
                    super::remote_vehicles::generic_player_seat(at, before, scale);
                (seat, lag.map(|_| previous))
            }
        };
        self.place_local_rider(lp, vehicle, seat, previous, teleport);
        Some(seat)
    }

    /// Puts the local player on `seat`, its previous position a teleport onto it on the first tick aboard or when `teleport`, else `previous` or where it stood.
    pub(in crate::game) fn place_local_rider(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        vehicle: u32,
        seat: Vec3,
        previous: Option<Vec3>,
        teleport: bool,
    ) {
        let Some(p) = lp.common.pl.player.as_mut() else {
            return;
        };
        let first = teleport || self.common.posed_rider != Some(vehicle);
        self.common.previous_position = if first {
            seat
        } else {
            previous.unwrap_or(p.position)
        };
        self.common.posed_rider = Some(vehicle);
        p.position = seat;
        p.velocity = Vec3::ZERO;
        p.fall_distance = 0.0;
        self.mirror_local_player_pose(lp);
    }

    /// `ClientLevel.isTickingEntity`: loaded chunk column membership on a remote client.
    pub(in crate::game::client_side) fn is_display_ticking(
        &self,
        lp: &crate::game::ClientTurn,
        pos: glam::DVec3,
    ) -> bool {
        if self.client.remote.is_none() {
            return true;
        }
        let cx = pos.x.floor() as i32 >> 4;
        let cz = pos.z.floor() as i32 >> 4;
        lp.common.lv.world.chunks.contains_key(&(cx, cz))
    }

    pub(in crate::game::client_side) fn client_entity_vehicle(&self, id: u32) -> Option<u32> {
        let key = self.client.replicas.key_by_wire_i32(id as i32)?;
        let vehicle = self
            .client
            .replica_store
            .view()
            .riding()
            .vehicle_of(ClientOccupant(key))?
            .key();
        self.client
            .replicas
            .wire_of_key(vehicle)
            .map(|wire| wire.get())
    }

    pub(in crate::game::client_side) fn entity_has_ancestor(
        &self,
        passenger: u32,
        ancestor: u32,
    ) -> bool {
        let mut cur = passenger;
        for _ in 0..16 {
            let Some(v) = self.client_entity_vehicle(cur) else {
                return false;
            };
            if v == ancestor {
                return true;
            }
            cur = v;
        }
        false
    }

    pub(in crate::game::client_side) fn entity_is_player(&self, id: u32) -> bool {
        self.client
            .remote
            .as_ref()
            .is_some_and(|r| r.entity_id as u32 == id || r.level_players.contains_key(&(id as i32)))
    }

    pub(in crate::game::client_side) fn entity_position_for_tick(
        &self,
        lp: &crate::game::ClientTurn,
        id: u32,
    ) -> Option<glam::DVec3> {
        if self
            .client
            .remote
            .as_ref()
            .is_some_and(|r| r.entity_id as u32 == id)
        {
            return lp
                .common
                .pl
                .player
                .as_ref()
                .map(|p| glam::DVec3::new(p.position.x, p.position.y, p.position.z));
        }
        let bodies = &lp.common.lv.bodies;
        if let Some(key) = self.client.replicas.key_by_wire_i32(id as i32)
            && (self.client.display_render.0.contains(key)
                || bodies.mobs.contains(key)
                || bodies.boats.contains(key)
                || bodies.carts.contains(key)
                || bodies.armor_stands.contains(key))
            && let Some(base) = self.client.replica_store.base(key)
        {
            return Some(glam::DVec3::from(base.position().components()));
        }
        if let Some(i) = self.client.interactions.get(&(id as i32)) {
            return Some(glam::DVec3::new(i.position.x, i.position.y, i.position.z));
        }
        None
    }

    /// `Entity.hasIndirectPassenger(minecraft.player)`.
    pub(in crate::game::client_side) fn display_has_indirect_local_player(
        &self,
        _lp: &crate::game::ClientTurn,
        id: u32,
    ) -> bool {
        let (Some((local, _)), Some(vehicle)) = (
            self.client.replicas.local(),
            self.client.replicas.key_by_wire_i32(id as i32),
        ) else {
            return false;
        };
        self.has_indirect_passenger(vehicle, local)
    }

    /// `Entity.countPlayerPassengers() > 0`.
    pub(in crate::game::client_side) fn entity_has_indirect_player(
        &self,
        lp: &crate::game::ClientTurn,
        id: u32,
    ) -> bool {
        if self.display_has_indirect_local_player(lp, id) {
            return true;
        }
        let Some(r) = self.client.remote.as_ref() else {
            return false;
        };
        for &pid in r.level_players.keys() {
            if pid != r.entity_id && self.entity_has_ancestor(pid as u32, id) {
                return true;
            }
        }
        false
    }

    /// `TickRateManager.isEntityFrozen(display)`.
    pub(in crate::game::client_side) fn is_display_frozen(
        &self,
        lp: &crate::game::ClientTurn,
        id: i32,
        running: bool,
    ) -> bool {
        !running && !self.entity_has_indirect_player(lp, id as u32)
    }

    /// `LevelExtractor.extractVisibleEntities` per-entity partial tick.
    pub(in crate::game::client_side) fn display_partial(
        &self,
        lp: &crate::game::ClientTurn,
        id: i32,
        fallback_alpha: f64,
    ) -> f64 {
        if self.common.clock.runs_normally() {
            fallback_alpha
        } else if self.is_display_frozen(lp, id, false) {
            self.common.clock.fraction()
        } else {
            self.common.clock.camera_fraction()
        }
    }

    /// `ClientLevel.tickEntities` + `tickPassenger`: whether this display ticks on this client tick.
    pub(in crate::game::client_side) fn display_should_tick(
        &self,
        lp: &crate::game::ClientTurn,
        display: DisplayView<'_>,
        running: bool,
    ) -> bool {
        if !self.is_display_ticking(lp, display.position()) {
            return false;
        }
        let Some(mut cur) = self.client_entity_vehicle(display.wire as u32) else {
            return !self.is_display_frozen(lp, display.wire, running);
        };
        // Passenger ticks recursively from its root vehicle (`ClientLevel.tickPassenger`): each ancestor must exist and be ticking, and the root vehicle must not be frozen.
        let mut root = cur;
        for _ in 0..16 {
            let Some(pos) = self.entity_position_for_tick(lp, cur) else {
                return false;
            };
            if !self.entity_is_player(cur) && !self.is_display_ticking(lp, pos) {
                return false;
            }
            root = cur;
            match self.client_entity_vehicle(cur) {
                Some(next) if next != cur => cur = next,
                _ => break,
            }
        }
        running || self.entity_is_player(root) || self.entity_has_indirect_player(lp, root)
    }

    /// The synced values a latched tick of display `key` commits, its item read with the server's registries.
    fn display_synced(&self, key: EntityKey) -> Option<DisplaySynced> {
        let body = self
            .client
            .replica_store
            .body(key)
            .and_then(FamilyBody::display_body)?;
        let (block, item, item_display) = self.display_sub_state(body);
        Some(DisplaySynced {
            data: TextDisplayData::from_slots(body.display(), body.text()),
            block,
            item,
            item_display,
        })
    }

    /// The block (`BlockDisplay` id 23) or item and its context (`ItemDisplay` ids 23-24) the body holds.
    fn display_sub_state(
        &self,
        body: &DisplayBody,
    ) -> (Option<BlockStateId>, Option<ItemStack>, u8) {
        let block = body
            .block()
            .map(|b| BlockStateId(u32::try_from(b.data_block_state_id.0).unwrap_or(0)));
        let item = body
            .item()
            .and_then(|i| i.data_item_stack_id.value().stack())
            .and_then(|stack| self.decode_remote_stack(stack));
        let item_display = body.item().map_or(0, |i| i.data_item_display_id as u8);
        (block, item, item_display)
    }

    /// One display's tick on a client: the common pose step, then the latched render state; the caller counted its tick.
    pub(in crate::game::client_side) fn tick_and_file_display(&mut self, key: EntityKey, id: u32) {
        let Some(mut pose) = self.display_pose(key) else {
            return;
        };
        let from = pose.position;
        pose.tick();
        self.put_display_pose(key, &pose);
        if self
            .client
            .display_render
            .0
            .get(key)
            .is_some_and(|render| render.latches.any())
            && let Some(tick_count) = self.client.replicas.live_pose(key).map(|p| p.tick_count)
            && let Some(synced) = self.display_synced(key)
            && let Some(render) = self.client.display_render.0.get_mut(key)
        {
            render.tick(tick_count, synced);
        }
        if pose.position != from {
            self.pick_section_move(id, pose.position.to_array());
        }
    }

    /// The displays' tick on a client (`ClientLevel.tickEntities` + `tickPassenger`). EntityTickEvent: once for the family, or each alone of a type a mod named, right before and right after its own tick; a canceled one keeps its state.
    pub fn tick_displays(&mut self, lp: &mut crate::game::ClientTurn, running: bool) {
        self.consume_display_latches();
        let turn: &crate::game::ClientTurn = lp;
        let eligible: Vec<(EntityKey, u32, &'static str)> = self
            .displays()
            .filter(|d| self.display_should_tick(turn, *d, running))
            .map(|d| (d.key, d.wire as u32, d.kind()))
            .collect();
        if eligible.is_empty() {
            return;
        }
        let mut round = self.native_tick_round(lp);
        if !round.told_listening() {
            for (key, id, _) in eligible {
                self.count_client_tick(id);
                self.tick_and_file_display(key, id);
            }
            return;
        }
        for (key, id, kind) in eligible {
            // A passenger's ride visit counts it before its own Pre.
            let passenger = self.client_passenger(id);
            if passenger {
                self.count_client_tick(id);
            }
            if self.native_tick_pre_one(lp, &mut round, id, kind) {
                if !passenger {
                    self.count_client_tick(id);
                }
                self.tick_and_file_display(key, id);
                self.native_tick_post_one(lp, &round, id, kind);
            }
        }
    }

    /// Active render `Camera` yaw and pitch (`DisplayRenderer.extractRenderState`), sharing the same camera source of truth as `particle_rotation` (`ThirdPersonFront` already baked in).
    pub fn display_camera_angles(&self) -> [f32; 2] {
        let (yaw, pitch, _) = self.client.posed_rotation.unwrap_or((
            self.client.view.y_rot,
            self.client.view.x_rot,
            0.0,
        ));
        [yaw, pitch]
    }

    /// `DisplayRenderer.getBlockLightLevel` and `getSkyLightLevel`: the brightness override, else the light at the entity (block light 15 when on fire).
    pub(in crate::game::client_side) fn display_light(
        world: &sunrise_level::world::World,
        d: &TextDisplayData,
        position: glam::DVec3,
        on_fire: bool,
    ) -> u32 {
        if d.brightness == -1 {
            let mut world_light = world.light(
                position.x.floor() as i32,
                position.y.floor() as i32,
                position.z.floor() as i32,
            );
            if on_fire {
                world_light |= 0x0F;
            }
            sunrise_client::block_entity_render::vertex_light(world_light)
        } else {
            ((d.brightness as u32 >> 20 & 15) * 16) | (((d.brightness as u32 >> 4 & 15) * 16) << 8)
        }
    }

    /// `Display.shouldRenderAtSqrDistance` (strict `<`, uninterpolated entity position, live `view_range`) and, when culling is active, `EntityRenderer.shouldRender` with `Display.getInterpolatedBoundingBox` inflated by 0.5 and `±2` fallback only on NaN or zero size.
    pub(in crate::game::client_side) fn display_in_view_with_frustum(
        camera: glam::DVec3,
        display: DisplayView<'_>,
        partial: f32,
        view_scale: f64,
        frustum: Option<&sunrise_client::gfx::JoinedFrusta>,
    ) -> bool {
        if !display.in_range(camera, view_scale) {
            return false;
        }
        if display.no_culling() {
            return true;
        }
        let (mut lo, mut hi) = display.interpolated_bounding_box(partial);
        lo -= glam::DVec3::splat(0.5);
        hi += glam::DVec3::splat(0.5);
        let size = ((hi.x - lo.x) + (hi.y - lo.y) + (hi.z - lo.z)) / 3.0;
        if lo.is_nan() || hi.is_nan() || size == 0.0 {
            let at = display.position();
            lo = at - glam::DVec3::splat(2.0);
            hi = at + glam::DVec3::splat(2.0);
        }
        frustum.is_none_or(|view| view.intersects((lo - camera).as_vec3(), (hi - camera).as_vec3()))
    }

    /// Unified visibility decision (`LevelExtractor.extractVisibleEntities` + `isEntityVisible`), shared by block/item/text display geometry, display name tags, and display shadows.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::game::client_side) fn display_visible_with_frustum(
        &self,
        lp: &crate::game::ClientTurn,
        display: DisplayView<'_>,
        camera: glam::DVec3,
        partial: f32,
        scale: f64,
        now: std::time::Instant,
        frustum: Option<&sunrise_client::gfx::JoinedFrusta>,
    ) -> bool {
        let id = display.wire as u32;
        if self.hides_as_camera(lp, id) {
            return false;
        }
        if !self.entity_section_visible(lp, display.position(), now) {
            return false;
        }
        if self.display_has_indirect_local_player(lp, id) {
            return true;
        }
        Self::display_in_view_with_frustum(camera, display, partial, scale, frustum)
    }

    pub(in crate::game::client_side) fn display_visible(
        &self,
        lp: &crate::game::ClientTurn,
        display: DisplayView<'_>,
        camera: glam::DVec3,
        partial: f32,
        scale: f64,
        now: std::time::Instant,
    ) -> bool {
        self.display_visible_with_frustum(
            lp,
            display,
            camera,
            partial,
            scale,
            now,
            self.client.view_frustum.as_ref(),
        )
    }

    /// `Display.getTeamColor` + `EntityRenderer.extractRenderState` outline color: live `glow_color` override when != -1, else team color, when shared flag 6 is set.
    pub(in crate::game::client_side) fn display_outline(
        &self,
        lp: &crate::game::ClientTurn,
        display: DisplayView<'_>,
    ) -> Option<u32> {
        let id = display.wire as u32;
        let vanilla = display.is_glowing().then(|| {
            let glow = display.glow_color();
            if glow != -1 {
                glow as u32 & 0xFF_FFFF
            } else {
                super::glowing::team_color(self.client_mob_team(lp, id))
            }
        });
        self.entity_outline(lp, id, display.kind(), vanilla)
    }

    /// The visible displays of `shows` with their per-entity partial tick, into `visible`.
    fn visible_displays(
        &self,
        lp: &crate::game::ClientTurn,
        shows: Shows,
        camera: glam::DVec3,
        partial: f64,
        visible: &mut Vec<(EntityKey, f64)>,
    ) {
        let scale = self.view_scale();
        let now = std::time::Instant::now();
        visible.clear();
        for display in self.displays().filter(|d| d.shows() == shows) {
            let entity_partial = self.display_partial(lp, display.wire, partial);
            if self.display_visible(lp, display, camera, entity_partial as f32, scale, now) {
                visible.push((display.key, entity_partial));
            }
        }
    }

    /// The render state a frame draws for display `key`; evaluating it advances `lastProgress` even before the first render state exists (`DisplayRenderer.extractRenderState`).
    fn display_frame_state(&mut self, key: EntityKey, partial: f32) -> Option<TextDisplayData> {
        let tick_count = self.client.replicas.live_pose(key)?.tick_count;
        let render = self.client.display_render.0.get_mut(key)?;
        let progress = render.calculate_interpolation_progress(tick_count, partial);
        render
            .render_state_ready
            .then(|| render.eval_render_state(progress))
    }

    /// `DisplayRenderer.BlockDisplayRenderer` and `ItemDisplayRenderer`: the block model or the item under the display's transformation, lit like any entity and never tinted by a hurt overlay.
    pub fn block_item_display_geometry(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        camera: glam::DVec3,
        partial: f64,
        out: &mut Vec<Vertex>,
    ) {
        let angles = self.display_camera_angles();
        let mut slots = std::mem::take(&mut self.client.block_display_parts_scratch);
        let mut translucent = std::mem::take(&mut self.client.translucent_display_collector);
        let mut visible = std::mem::take(&mut self.client.display_visible_scratch);
        translucent.clear();
        for shows in [Shows::Block, Shows::Item] {
            self.mark_entity(out.len(), shows.kind());
            // Visibility and partial ticks are read before any frame state moves, so vehicle chains resolve on this tick's poses.
            self.visible_displays(lp, shows, camera, partial, &mut visible);
            for &(key, entity_partial) in &visible {
                let partial_f32 = entity_partial as f32;
                let Some(d) = self.display_frame_state(key, partial_f32) else {
                    continue;
                };
                let Some(display) = self.display_view(key) else {
                    continue;
                };
                let id = display.wire;
                let position = display.render_position(entity_partial);
                let rotation = display.rotation_at(partial_f32);
                let on_fire = display.is_on_fire();
                let shown_block = display.render.shown_block;
                let shown_item = display.render.shown_item.clone();
                let shown_item_display = display.render.shown_item_display;
                let outline = self.display_outline(lp, display);
                let pose = d.pose((position - camera).as_vec3().to_array(), rotation, angles);
                if !pose.m.into_iter().all(f32::is_finite) {
                    continue;
                }
                let light = Self::display_light(&lp.common.lv.world, &d, position, on_fire);
                if let Some(state) = shown_block {
                    let effective_light = self.block_display_light(state, light);
                    translucent.scratch.clear();
                    // BlockModelResolver.update: model seed 42, single resolved sheet, JOML pose.
                    let is_translucent = self.block_display_model_vertices(
                        state,
                        42,
                        pose,
                        effective_light,
                        &mut slots,
                        &mut translucent.scratch,
                    );
                    // CompositeBlockModel.update: special model receives the same resolved light.
                    if self
                        .common
                        .res
                        .facts()
                        .get(state)
                        .name
                        .strip_prefix("minecraft:")
                        .is_some_and(has_special_model)
                    {
                        self.special_block_model(
                            lp,
                            state,
                            pose.to_glam(),
                            super::minecarts_client::special_light(effective_light),
                            &mut translucent.scratch,
                        );
                    }
                    if let Some(rgb) = outline
                        && !translucent.scratch.is_empty()
                    {
                        self.mark_outline(&translucent.scratch, rgb);
                    }
                    if is_translucent {
                        let start = translucent.verts.len();
                        translucent.verts.extend_from_slice(&translucent.scratch);
                        let c = pose.transform_position([0.5, 0.5, 0.5]);
                        let dist_sq = submit_distance_sq(c[0], c[1], c[2]);
                        translucent.push(dist_sq, 0, start..translucent.verts.len());
                    } else {
                        out.extend_from_slice(&translucent.scratch);
                    }
                } else if let Some(stack) = &shown_item {
                    let context = match shown_item_display {
                        1 => DisplayContext::ThirdPersonLeftHand,
                        2 => DisplayContext::ThirdPersonRightHand,
                        3 => DisplayContext::FirstPersonLeftHand,
                        4 => DisplayContext::FirstPersonRightHand,
                        5 => DisplayContext::Head,
                        6 => DisplayContext::Gui,
                        7 => DisplayContext::Ground,
                        8 => DisplayContext::Fixed,
                        9 => DisplayContext::OnShelf,
                        _ => DisplayContext::None,
                    };
                    // updateForNonLiving: seeded by the entity id; rotateY(PI) in JOML order.
                    let state = self.resolve_item(lp, stack, context, None, id);
                    let mut item_pose = pose;
                    item_pose.rotate_y(std::f32::consts::PI);
                    translucent.scratch.clear();
                    self.submit_item_world_joml(
                        lp,
                        &state,
                        item_pose,
                        light,
                        &mut translucent.scratch,
                    );
                    if let Some(rgb) = outline {
                        match state.outline_layers() {
                            None if !translucent.scratch.is_empty() => {
                                self.mark_outline(&translucent.scratch, rgb);
                            }
                            None => {}
                            Some(outlined) => {
                                let mut silhouette = Vec::new();
                                self.submit_item_world_joml(
                                    lp,
                                    &outlined,
                                    item_pose,
                                    light,
                                    &mut silhouette,
                                );
                                self.mark_outline(&silhouette, rgb);
                            }
                        }
                    }
                    let tr_start = translucent.verts.len();
                    for quad in translucent.scratch.as_chunks::<4>().0 {
                        let ov = quad[0].layer & 0xffff;
                        if ov == TRANSLUCENT_ITEM_OVERLAY || ov == TRANSLUCENT_GLINT_ITEM_OVERLAY {
                            translucent.verts.extend_from_slice(quad);
                        } else {
                            out.extend_from_slice(quad);
                        }
                    }
                    if translucent.verts.len() > tr_start {
                        let dist_sq =
                            submit_distance_sq(item_pose.m[12], item_pose.m[13], item_pose.m[14]);
                        translucent.push(dist_sq, 1, tr_start..translucent.verts.len());
                    }
                }
            }
        }
        translucent.flush(out);
        self.mark_entity(out.len(), "");
        self.client.display_visible_scratch = visible;
        self.client.block_display_parts_scratch = slots;
        self.client.translucent_display_collector = translucent;
    }

    pub fn text_display_geometry(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        camera: glam::DVec3,
        partial: f64,
        normal: &mut Vec<Vertex>,
        see_through: &mut SeeThroughCollector,
    ) {
        self.client.text_display_vertices = 0;
        self.mark_translucent_entity(normal.len(), Shows::Text.kind());
        let angles = self.display_camera_angles();
        let background = self.client.settings.text_background(0.25);
        let mut inline_profiles = std::mem::take(&mut self.client.display_inline_profiles_scratch);
        inline_profiles.clear();
        let mut visible = std::mem::take(&mut self.client.display_visible_scratch);
        self.visible_displays(lp, Shows::Text, camera, partial, &mut visible);
        for &(key, entity_partial) in &visible {
            let partial_f32 = entity_partial as f32;
            let Some(d) = self.display_frame_state(key, partial_f32) else {
                continue;
            };
            if d.text.is_empty() {
                continue;
            }
            let Some(display) = self.display_view(key) else {
                continue;
            };
            let position = display.render_position(entity_partial);
            let rotation = display.rotation_at(partial_f32);
            let on_fire = display.is_on_fire();
            let lines = self
                .client
                .display_render
                .0
                .get_mut(key)
                .and_then(|render| render.lines.take());
            let mut cached = match lines {
                Some(mut cached) => {
                    cached.update(&self.client.gui.atlas, &d, background);
                    cached
                }
                None => CachedQuads::new(&self.client.gui.atlas, &d, background),
            };
            self.client.map_patches.append(&mut cached.batch.patches);
            inline_profiles.append(&mut cached.batch.inline_profiles);
            let mut pose = d.pose((position - camera).as_vec3().to_array(), rotation, angles);
            cached.lines.apply_pose(&mut pose);
            let valid = pose.m.into_iter().all(f32::is_finite) && !cached.batch.vertices.is_empty();
            if valid {
                let batch = &cached.batch;
                let light = Self::display_light(&lp.common.lv.world, &d, position, on_fire);
                // Font.DisplayMode: SEE_THROUGH sorts per submit; POLYGON_OFFSET splits opaque text (`canRenderAsSolid`) from backgrounds and translucent text.
                let through = d.flags & 2 != 0;
                let solid_text = d.opacity == -1;
                let st_start = see_through.start();
                let out = if through {
                    see_through.buffer_mut()
                } else {
                    &mut *normal
                };
                for (quad_idx, quad) in batch.vertices.as_chunks::<6>().0.iter().enumerate() {
                    let is_bg = quad_idx * 6 < cached.bg_vertices;
                    let layer = if through {
                        2
                    } else if !is_bg && solid_text {
                        TEXT_POLYGON_OFFSET_SOLID_OVERLAY
                    } else {
                        TEXT_POLYGON_OFFSET_OVERLAY
                    };
                    for i in display_render::CORNERS {
                        let v = quad[i];
                        let pos = pose.transform_position([v.pos[0], v.pos[1], v.depth]);
                        out.push(Vertex {
                            pos,
                            uv: v.uv,
                            color: v.color,
                            light,
                            layer,
                            normal: [0; 4],

                            glint_uv: [0.0, 0.0],
                        });
                    }
                }
                if through {
                    let dist_sq = submit_distance_sq(pose.m[12], pose.m[13], pose.m[14]);
                    see_through.finish(st_start, dist_sq);
                }
                self.client.text_display_vertices += batch.vertices.len() / 6 * 4;
            }
            if let Some(render) = self.client.display_render.0.get_mut(key) {
                render.lines = Some(cached);
            }
        }
        self.client.display_visible_scratch = visible;
        if !inline_profiles.is_empty() {
            self.resolve_inline_profiles(&inline_profiles);
        }
        inline_profiles.clear();
        self.client.display_inline_profiles_scratch = inline_profiles;
    }

    /// `Display.addAdditionalSaveData` of the synced values, not the display's interpolated render state.
    pub(in crate::game) fn write_display_nbt(
        &self,
        tag: &mut Tag,
        key: EntityKey,
        registry: &BlockRegistry,
        items: &Items,
    ) -> Option<()> {
        let shows = self.client.display_render.0.get(key)?.shows;
        let body = self
            .client
            .replica_store
            .body(key)
            .and_then(FamilyBody::display_body)?;
        let Tag::Compound(fields) = tag else {
            return Some(());
        };
        let d = body.display();
        let real = |v: f32| Tag::Float(if v == 0.0 { 0 } else { v.to_bits() });
        let floats = |parts: &[f32]| Tag::List(parts.iter().copied().map(real).collect());
        let transform = Tag::compound([
            ("translation", floats(&d.data_translation_id)),
            ("left_rotation", floats(&d.data_left_rotation_id)),
            ("scale", floats(&d.data_scale_id)),
            ("right_rotation", floats(&d.data_right_rotation_id)),
        ]);
        let billboard = mod_api::Billboard::ALL
            .get(usize::from(d.data_billboard_render_constraints_id as u8))
            .copied()
            .unwrap_or(mod_api::Billboard::Fixed);
        for (key, value) in [
            ("transformation", transform),
            ("billboard", Tag::String(billboard.name().into())),
            (
                "interpolation_duration",
                Tag::Int(d.data_transformation_interpolation_duration_id),
            ),
            (
                "teleport_duration",
                Tag::Int(d.data_pos_rot_interpolation_duration_id),
            ),
            ("view_range", real(d.data_view_range_id)),
            ("shadow_radius", real(d.data_shadow_radius_id)),
            ("shadow_strength", real(d.data_shadow_strength_id)),
            ("width", real(d.data_width_id)),
            ("height", real(d.data_height_id)),
            (
                "glow_color_override",
                Tag::Int(d.data_glow_color_override_id),
            ),
        ] {
            fields.insert(key.into(), value);
        }
        fields.remove(&"start_interpolation".into());
        let light = d.data_brightness_override_id;
        if light == -1 {
            fields.remove(&"brightness".into());
        } else {
            fields.insert(
                "brightness".into(),
                Tag::compound([
                    ("block", Tag::Int((light >> 4) & 15)),
                    ("sky", Tag::Int((light >> 20) & 15)),
                ]),
            );
        }
        let (block, item, item_display) = self.display_sub_state(body);
        match shows {
            Shows::Block => {
                fields.insert(
                    "block_state".into(),
                    sunrise_sim::entity_nbt::state_to_nbt(
                        registry,
                        block.unwrap_or(BlockStateId(0)),
                    ),
                );
            }
            Shows::Item => {
                let context = mod_api::ItemDisplayContext::ALL
                    .get(usize::from(item_display))
                    .copied()
                    .unwrap_or(mod_api::ItemDisplayContext::None);
                fields.insert("item_display".into(), Tag::String(context.name().into()));
                match &item {
                    Some(stack) => {
                        fields.insert(
                            "item".into(),
                            sunrise_items::item_nbt::item_to_nbt(stack, items),
                        );
                    }
                    None => {
                        fields.remove(&"item".into());
                    }
                }
            }
            Shows::Text => {
                let Some(text) = body.text() else {
                    return Some(());
                };
                let flags = text.data_style_flags_id;
                let alignment = if flags & 8 != 0 {
                    mod_api::TextAlignment::Left
                } else if flags & 16 != 0 {
                    mod_api::TextAlignment::Right
                } else {
                    mod_api::TextAlignment::Center
                };
                for (key, value) in [
                    ("text", clone_tag(&text.data_text_id.0)),
                    ("line_width", Tag::Int(text.data_line_width_id)),
                    ("background", Tag::Int(text.data_background_color_id)),
                    ("text_opacity", Tag::Byte(text.data_text_opacity_id)),
                    ("shadow", Tag::Byte(i8::from(flags & 1 != 0))),
                    ("see_through", Tag::Byte(i8::from(flags & 2 != 0))),
                    ("default_background", Tag::Byte(i8::from(flags & 4 != 0))),
                    ("alignment", Tag::String(alignment.name().into())),
                ] {
                    fields.insert(key.into(), value);
                }
            }
        }
        Some(())
    }
}

/// Whether vanilla's built-in block models give this block a special model, drawn by its block-entity renderer.
pub(in crate::game::client_side) fn has_special_model(block: &str) -> bool {
    matches!(
        block,
        "bell"
            | "conduit"
            | "decorated_pot"
            | "enchanting_table"
            | "end_gateway"
            | "end_portal"
            | "chest"
            | "trapped_chest"
            | "ender_chest"
            | "shulker_box"
    ) || block.ends_with("_banner")
        || block.ends_with("_shulker_box")
        || block.ends_with("_skull")
        || (block.ends_with("_head") && block != "piston_head")
        || block.contains("copper_chest")
        || block.contains("copper_golem_statue")
}

use sunrise_gameplay_common::game::native_ticks::NativeTicksGameExt1 as _;

#[cfg(feature = "client")]
#[cfg(test)]
pub(in crate::game) mod tests {
    use super::*;

    fn pose(position: [f64; 3], yaw: f32, teleport_duration: i32) -> DisplayPose {
        let at = glam::DVec3::from(position);
        DisplayPose {
            position: at,
            previous: at,
            rotation: [yaw, 0.0],
            old_rotation: [yaw, 0.0],
            linear: LinearInterpolation::new(0),
            teleport_duration,
        }
    }

    fn latch(render: &mut DisplayRender, start: bool, duration: bool, state: bool) {
        render.latch(DisplayLatches {
            update_start_tick: start,
            update_interpolation_duration: duration,
            update_render_state: state,
        });
    }

    fn synced(data: &TextDisplayData) -> DisplaySynced {
        DisplaySynced {
            data: data.clone(),
            block: None,
            item: None,
            item_display: 0,
        }
    }

    #[test]
    fn culled_display_keeps_quads_across_frame_rollover() {
        let atlas = sunrise_client::hud::HudAtlas::boot();
        let mut display = DisplayRender::new(Shows::Text);
        let d = TextDisplayData {
            text: std::sync::Arc::new(sunrise_game_data::text::Text::literal("Culled")),
            ..Default::default()
        };
        let cache = CachedQuads::new(&atlas, &d, 0);
        let allocation = cache.batch.vertices.as_ptr();
        display.lines = Some(cache);
        for _ in 0..2 {
            let cached = display
                .lines
                .take()
                .filter(|c| c.matches(&d, 0, atlas.font.epoch(), atlas.revision))
                .unwrap_or_else(|| panic!("culled display rebuilt its glyphs"));
            let cached = display.lines.insert(cached);
            let matrix = glam::Mat4::from_translation(glam::Vec3::Z * 5.0) * cached.lines.pose();
            let (lo, _) = cached.transformed_bounds(matrix);
            assert!(lo.z > 0.0, "the display is behind the camera");
            assert_eq!(cached.batch.vertices.as_ptr(), allocation);
        }
    }

    #[test]
    fn cached_text_quads_match_fresh_and_invalidate() {
        let atlas = sunrise_client::hud::HudAtlas::boot();
        let mut d = TextDisplayData {
            text: std::sync::Arc::new(sunrise_game_data::text::Text::literal("Hologram")),
            ..Default::default()
        };
        let cache = CachedQuads::new(&atlas, &d, 0);
        let mut fresh = sunrise_client::hud::HudBatch::scratch([1, 1]);
        display_render::draw(&mut fresh, &atlas, &d, &cache.lines, 0);
        let vertices = |b: &sunrise_client::hud::HudBatch| {
            b.vertices
                .iter()
                .map(|v| (v.pos, v.uv, v.color, v.depth))
                .collect::<Vec<_>>()
        };
        assert_eq!(vertices(&cache.batch), vertices(&fresh));
        let matches = |d: &TextDisplayData| cache.matches(d, 0, atlas.font.epoch(), atlas.revision);
        assert!(matches(&d));
        for change in 0..7 {
            let mut changed = d.clone();
            match change {
                0 => {
                    changed.text =
                        std::sync::Arc::new(sunrise_game_data::text::Text::literal("Changed"))
                }
                1 => changed.text = std::sync::Arc::new((*d.text).clone().bold()),
                2 => changed.opacity = 40,
                3 => changed.background = 0,
                4 => changed.flags = 1,
                5 => changed.flags = 2,
                _ => changed.line_width = 10,
            }
            assert!(!matches(&changed));
        }
        assert!(!cache.matches(&d, 1, atlas.font.epoch(), atlas.revision));
        assert!(!cache.matches(&d, 0, atlas.font.epoch() + 1, atlas.revision));
        assert!(!cache.matches(&d, 0, atlas.font.epoch(), atlas.revision + 1));
        d.text = std::sync::Arc::new(sunrise_game_data::text::Text::legacy("§kSecret"));
        let cache = CachedQuads::new(&atlas, &d, 0);
        assert!(!cache.matches(&d, 0, atlas.font.epoch(), atlas.revision));
        // A plugin hologram sends `§k` inside a literal JSON string: the font resolves it, so its glyphs still change every frame.
        d.text = std::sync::Arc::new(sunrise_game_data::text::Text::literal("§kSecret"));
        let cache = CachedQuads::new(&atlas, &d, 0);
        assert!(!cache.matches(&d, 0, atlas.font.epoch(), atlas.revision));
    }

    #[test]
    fn transformed_text_bounds_reach_into_view_but_not_from_behind() {
        let atlas = sunrise_client::hud::HudAtlas::boot();
        let d = TextDisplayData {
            text: std::sync::Arc::new(sunrise_game_data::text::Text::literal("Wide hologram")),
            ..Default::default()
        };
        let cache = CachedQuads::new(&atlas, &d, 0);
        // A 90-degree camera looking down -Z has side planes x +/- z, y +/- z, and the near plane z = -0.05.
        let visible = |matrix| {
            let (lo, hi) = cache.transformed_bounds(matrix);
            hi.x >= lo.z && lo.x <= -lo.z && hi.y >= lo.z && lo.y <= -lo.z && lo.z <= -0.05
        };
        let pose = |x, z, scale| {
            glam::Mat4::from_translation(glam::Vec3::new(x, 0.0, z))
                * glam::Mat4::from_scale(glam::Vec3::splat(scale))
                * cache.lines.pose()
        };
        assert!(visible(pose(6.0, -5.0, 20.0)));
        assert!(!visible(pose(100.0, -5.0, 1.0)));
        assert!(!visible(pose(0.0, 5.0, 1.0)));
    }

    #[test]
    fn metadata_and_position_interpolation_keep_their_separate_clocks() {
        let mut d = pose([0.0; 3], 0.0, 0);
        let mut render = DisplayRender::new(Shows::Text);
        let mut data = TextDisplayData {
            translation: [0.0; 3],
            ..Default::default()
        };
        latch(&mut render, false, false, true);
        render.tick(1, synced(&data));
        data.interpolation_delay = 0;
        data.interpolation_duration = 4;
        data.translation = [4.0, 0.0, 0.0];
        d.teleport_duration = 2;
        latch(&mut render, true, true, true);
        render.tick(2, synced(&data));
        let at = |render: &DisplayRender, age, partial| {
            render
                .shown
                .blend(&render.from, render.progress(age, partial))
                .translation[0]
        };
        assert_eq!(at(&render, 2, 0.5), 0.5);
        d.move_to([2.0, 0.0, 0.0], Some((90.0, 0.0)));
        d.tick();
        assert_eq!(d.position.x, 1.0);
        assert_eq!(d.rotation[0], 45.0);
        d.tick();
        assert_eq!(d.position.x, 2.0);
        assert_eq!(at(&render, 4, 0.0), 2.0);
    }

    /// A display riding a vehicle sits where `positionRider` (`ride`) places it after `tick()`, moving from the last tick's seat while preserving active rotation interpolation.
    #[test]
    fn a_ridden_display_moves_from_seat_to_seat() {
        let mut d = pose([0.0, 64.0, 0.0], 0.0, 3);
        d.move_to([9.0, 64.0, 9.0], Some((90.0, 0.0)));
        let seat = glam::DVec3::new(0.0, 65.8, 0.0);
        d.ride(seat);
        assert_eq!(d.position, seat);
        assert!(d.is_interpolating());
        // Entity.rideTick runs tick() (advancing rotation) then vehicle.positionRider (setPos).
        d.tick();
        d.ride(seat);
        assert_eq!((d.previous, d.position), (seat, seat));
        assert_eq!(d.rotation[0], 30.0);
        let next = glam::DVec3::new(1.0, 65.8, 0.0);
        d.tick();
        d.ride(next);
        assert_eq!((d.previous, d.position), (seat, next));
        assert_eq!(d.rotation[0], 60.0);
    }

    #[test]
    fn movement_packets_distinguish_position_sync_and_relative_teleport() {
        use sunrise_protocol::packets::play::relative as rel;

        // PositionSync from x=0 to x=65 (> 64 blocks) snaps even with a 10-tick duration.
        let mut d = pose([0.0; 3], 0.0, 10);
        assert!(!d.apply_position_sync([65.0, 0.0, 0.0], Some((20.0, 10.0)), true));
        assert_eq!(d.position.x, 65.0);
        assert_eq!(d.previous.x, 65.0);
        assert!(!d.is_interpolating());

        // PositionSync when not ticking snaps even within 64 blocks.
        assert!(!d.apply_position_sync([66.0, 0.0, 0.0], Some((25.0, 0.0)), false));
        assert_eq!(d.position.x, 66.0);

        // Teleport with relative +15° yaw against an active 30° target queues 45°.
        let mut dt = pose([0.0; 3], 0.0, 10);
        dt.move_to([10.0, 0.0, 0.0], Some((30.0, 0.0)));
        let flags = rel::X | rel::Y | rel::Z | rel::Y_ROT;
        assert!(
            dt.apply_teleport_packet([0.0, 0.0, 0.0], 15.0, 0.0, flags)
                .1
        );
        for _ in 0..10 {
            dt.tick();
        }
        assert_eq!(dt.rotation[0], 45.0);

        // Teleport > 4096 dist² resolves old pose independently on non-interpolated path.
        let mut df = pose([1.0, 2.0, 3.0], 10.0, 0);
        df.snap_to(glam::DVec3::new(1.0, 2.0, 3.0), 10.0, 5.0);
        df.previous = glam::DVec3::new(-4.0, -5.0, -6.0);
        df.old_rotation = [20.0, -10.0];
        assert!(
            !df.apply_teleport_packet([100.0, 0.0, 0.0], 15.0, 0.0, flags)
                .1
        );
        assert_eq!(df.position, glam::DVec3::new(101.0, 2.0, 3.0));
        assert_eq!(df.previous, glam::DVec3::new(96.0, -5.0, -6.0));
        assert_eq!(df.rotation, [25.0, 0.0]);
        assert_eq!(df.old_rotation, [35.0, 0.0]);
    }

    #[test]
    fn rotation_arithmetic_snap_nonfinite_and_partial_endpoints() {
        let mut d = pose([0.0; 3], 0.0, 3);
        d.move_to([0.0; 3], Some((0.0, 7.0)));
        d.tick();
        // Double-precision linear interpolation step: (0.0 + (7.0 - 0.0) / 3.0) as f32.
        assert_eq!(
            d.rotation[1].to_bits(),
            ((7.0_f64 / 3.0_f64) as f32).to_bits()
        );

        d.snap_to(glam::DVec3::ZERO, 400.0, 400.0);
        assert_eq!(d.rotation[0], 400.0);
        assert_eq!(d.rotation[1], 40.0);
        d.set_y_rot(f32::NAN);
        d.set_x_rot(f32::INFINITY);
        assert_eq!(d.rotation, [400.0, 40.0]);

        d.snap_to(glam::DVec3::ZERO, 0.0, 0.0);
        d.old_rotation = [350.0, 0.0];
        assert_eq!(
            rotation_at(d.old_rotation, d.rotation, 1.0)[0].to_bits(),
            0.0_f32.to_bits()
        );
    }

    #[test]
    fn partial_moves_negative_duration_repeat_age_wrap_and_nan_range() {
        // Duration=0 rotation-only packet completes active X target.
        let mut d = pose([0.0; 3], 0.0, 4);
        d.move_to([10.0, 0.0, 0.0], Some((0.0, 0.0)));
        d.tick();
        d.teleport_duration = 0;
        d.move_to_opt(None, Some((45.0, 0.0)));
        assert_eq!(d.position.x, 10.0);
        assert_eq!(d.rotation[0], 45.0);

        // Repeating identical target after setting negative duration preserves active ease.
        let mut dn = pose([0.0; 3], 0.0, 4);
        dn.move_to([4.0, 0.0, 0.0], Some((0.0, 0.0)));
        dn.tick();
        dn.teleport_duration = -2;
        dn.move_to([4.0, 0.0, 0.0], Some((0.0, 0.0)));
        dn.tick();
        assert_eq!(dn.position.x, 2.0);

        // A new target under a negative duration stops the ease where it is.
        dn.move_to([8.0, 0.0, 0.0], Some((0.0, 0.0)));
        assert!(!dn.is_interpolating());
        dn.tick();
        assert_eq!(dn.position.x, 2.0);

        // Age + start_delta wraps in i32 before widening to i64 (age becomes 2 on tick 2).
        let mut dw = DisplayRender::new(Shows::Text);
        let mut data = TextDisplayData::default();
        latch(&mut dw, false, false, true);
        dw.tick(1, synced(&data));
        data.interpolation_delay = i32::MAX;
        data.interpolation_duration = 4;
        data.translation = [4.0, 0.0, 0.0];
        latch(&mut dw, true, true, true);
        // 2i32.wrapping_add(i32::MAX) == i32::MIN + 1
        dw.tick(2, synced(&data));
        assert_eq!(dw.start, i64::from(i32::MIN + 1));
        assert_eq!(dw.progress(2, 0.0), 1.0);

        // NaN view_range is rejected by strict range check.
        assert!(!in_view_range(
            glam::DVec3::ZERO,
            glam::DVec3::ZERO,
            f32::NAN,
            1.0
        ));
    }

    #[test]
    fn see_through_collector_sorts_tags_and_displays_together() {
        let mut collector = SeeThroughCollector::default();
        let make = |c: u32| {
            [sunrise_client::mesher::Vertex {
                pos: [0.0; 3],
                uv: [0.0; 2],
                layer: 0,
                color: c,
                light: 0,
                normal: [0; 4],
                glint_uv: [0.0; 2],
            }; 4]
        };
        let submit = |collector: &mut SeeThroughCollector, dist_sq: f32, verts: &[Vertex]| {
            let start = collector.start();
            collector.buffer_mut().extend_from_slice(verts);
            collector.finish(start, dist_sq);
        };
        submit(&mut collector, submit_distance_sq(0.0, 0.0, -2.0), &make(1)); // near tag
        submit(&mut collector, submit_distance_sq(0.0, 0.0, -5.0), &make(2)); // far display
        submit(&mut collector, submit_distance_sq(0.0, 0.0, -5.0), &make(3)); // tie display
        let mut out = Vec::new();
        collector.flush(&mut out);
        let order: Vec<u32> = out.as_chunks::<4>().0.iter().map(|q| q[0].color).collect();
        assert_eq!(order, vec![2, 3, 1]);
    }
}
