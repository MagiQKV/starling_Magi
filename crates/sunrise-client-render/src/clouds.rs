//! Cloud visibility and flat/fancy cell geometry (`CloudRenderer`).
/// `EnvironmentAttributes.CLOUD_HEIGHT`'s default (the overworld's `visual/cloud_height`); the
/// layer itself follows [`Input::height`].
pub const CLOUD_HEIGHT: f32 = 192.33;

/// Whether the cloud color has any packed alpha (vanilla gates the clouds on it).
pub fn has_color(alpha: f32) -> bool {
    (alpha.clamp(0.0, 1.0) * 255.0) as u8 > 0
}

/// `LevelRenderer`: skip OFF clouds and colors with no packed alpha.
pub fn visible(mode: &str, alpha: f32) -> bool {
    mode != "false" && has_color(alpha)
}

/// `buildFlatCell`: bottom plane, in both windings for the culled cloud pipeline.
pub fn flat_cell(x: f32, z: f32, bottom: f32) -> [[[f32; 3]; 4]; 2] {
    let p = [
        [x + 12.0, bottom, z],
        [x + 12.0, bottom, z + 12.0],
        [x, bottom, z + 12.0],
        [x, bottom, z],
    ];
    [p, [p[3], p[2], p[1], p[0]]]
}

/// Direction order is DOWN, UP, NORTH, SOUTH, WEST, EAST; inward faces use bits 6..12.
pub fn face_mask(x: i32, z: i32, bottom: f32, empty: [bool; 4]) -> u16 {
    let mut mask = 0;
    if bottom <= 0.0 {
        mask |= 1 << 1;
    }
    if bottom + 4.0 >= 0.0 {
        mask |= 1;
    }
    for (i, visible) in [z > 0, z < 0, x > 0, x < 0].into_iter().enumerate() {
        if empty[i] && visible {
            mask |= 1 << (i + 2);
        }
    }
    if x.abs() <= 1 && z.abs() <= 1 {
        mask |= 63 << 6;
    }
    mask
}

/// Exterior faces first, then reversed interior faces, in vanilla emission order.
pub fn faces(mask: u16) -> impl Iterator<Item = (u8, bool)> {
    [1, 0, 2, 3, 4, 5]
        .into_iter()
        .filter(move |d| mask & (1 << d) != 0)
        .map(|d| (d, false))
        .chain(
            (0..6)
                .filter(move |d| mask & (1 << (d + 6)) != 0)
                .map(|d| (d, true)),
        )
}

/// `CloudRenderer.prepare`: the cell radius for the Cloud Distance option
/// (in chunks), independent of the render distance.
pub fn radius_cells(cloud_range_chunks: i32) -> i32 {
    ((cloud_range_chunks * 16) as f32 / 12.0).ceil() as i32
}

/// Cells the mesh's origin snaps to. The mesh is a window on the cloud pattern around the
/// camera's cell, so it used to be rebuilt, and the whole array re-uploaded, on every cell
/// crossed: 6.5 MB, about 11 ms at the default 128-chunk range, the worst frame of a flight.
/// Anchoring the origin to a coarser grid rebuilds it once every `SNAP_CELLS` cells instead,
/// and `Uniform::offset` carries the remaining shift. The ring of cells the shift can leave
/// uncovered at the far side lies past the cloud fog end, where the cloud fade has already
/// taken the alpha to 0 (`entity.wgsl`'s `fs_entity`), so the extra cells cost only the
/// vertices they add.
const SNAP_CELLS: i64 = 4;

#[derive(Clone)]
pub struct CellIter {
    radius: i32,
    ring: i32,
    x: i32,
    pending_z: Option<i32>,
}

impl CellIter {
    pub fn new(radius: i32) -> Self {
        Self {
            radius,
            ring: 0,
            x: 0,
            pending_z: None,
        }
    }
}

impl Iterator for CellIter {
    type Item = (i32, i32);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if let Some(z) = self.pending_z.take() {
            let x = self.x;
            self.x += 1;
            return Some((x, z));
        }
        let r2 = self.radius * self.radius;
        while self.ring <= 2 * self.radius {
            let min_abs = self.ring - self.radius;
            while self.x <= self.ring {
                if min_abs > 0 && self.x > -min_abs && self.x < min_abs {
                    self.x = min_abs;
                }
                let x = self.x;
                let z = self.ring - x.abs();
                if z <= self.radius && x * x + z * z <= r2 {
                    if z != 0 {
                        self.pending_z = Some(z);
                        return Some((x, -z));
                    } else {
                        self.x += 1;
                        return Some((x, 0));
                    }
                }
                self.x += 1;
            }
            self.ring += 1;
            self.x = -self.ring;
        }
        None
    }
}

/// CloudRenderer builds cells in expanding Manhattan rings, nearest first.
pub fn cells(radius: i32) -> CellIter {
    CellIter::new(radius)
}

/// Per-frame cloud inputs. Resources are immutable for the renderer's lifetime:
/// resource-pack reloads replace the renderer and its cache together.
pub struct Input<'a> {
    pub texture: &'a (u32, u32, Vec<bool>),
    pub uv: [f32; 2],
    pub camera: glam::DVec3,
    pub time: i64,
    pub partial_tick: f64,
    pub range: i32,
    pub fast: bool,
    pub color: [f32; 4],
    /// The layer's bottom: `EnvironmentAttributes.CLOUD_HEIGHT` probed at the camera this frame
    /// (`LevelExtractor`: `levelRenderState.cloudHeight`, a float), as the game samples it
    /// (`environment::Sky::cloud_height`).
    pub height: f32,
}

#[derive(Debug, PartialEq, Eq)]
struct MeshKey {
    cell_x: i64,
    cell_z: i64,
    radius: i32,
    fast: bool,
    // The two vertical face tests include both surfaces at the boundaries.
    top: bool,
    bottom: bool,
    // The camera's cell within the snapped origin's, for the 3x3 cells whose inward
    // faces are drawn. Only read while the camera is inside the layer.
    sub_x: i32,
    sub_z: i32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Uniform {
    offset: [f32; 4],
    colors: [[f32; 4]; 4],
    uv: [f32; 4],
}

impl Uniform {
    #[inline]
    pub(crate) fn offset(&self) -> [f32; 3] {
        [self.offset[0], self.offset[1], self.offset[2]]
    }
}

/// Packed 8-byte GPU cloud face record emitted by `clouds_gpu.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GpuFace {
    /// Signed 16-bit `(dx, dz)` cell offsets packed as `(dx as u16 as u32) | ((dz as u16 as u32) << 16)`.
    pub xz: u32,
    /// `0..6` fancy exterior, `6..12` fancy interior, `12` fast flat bottom, `13` fast flat top.
    pub face_code: u32,
}

pub const CLOUD_FACE_FLAT_DOWN: u32 = 12;
pub const CLOUD_FACE_FLAT_UP: u32 = 13;

impl GpuFace {
    #[inline]
    pub const fn pack(dx: i32, dz: i32, face_code: u32) -> Self {
        let lo = (dx as i16 as u16) as u32;
        let hi = (dz as i16 as u16) as u32;
        Self {
            xz: lo | (hi << 16),
            face_code,
        }
    }

    #[inline]
    pub const fn dx(self) -> i32 {
        (self.xz as u16 as i16) as i32
    }

    #[inline]
    pub const fn dz(self) -> i32 {
        ((self.xz >> 16) as u16 as i16) as i32
    }

    /// Expand this 8-byte face into the exact 4 [`crate::mesher::Vertex`] corners matching [`emit_face`]/[`emit_flat_cell`].
    pub fn vertices(self, uv: [f32; 2]) -> [crate::mesher::Vertex; 4] {
        let mut out = Vec::with_capacity(4);
        let x0 = self.dx() as f32 * 12.0;
        let z0 = self.dz() as f32 * 12.0;
        match self.face_code {
            0..=5 => emit_face(&mut out, self.face_code as usize, false, x0, z0, uv),
            6..=11 => emit_face(&mut out, (self.face_code - 6) as usize, true, x0, z0, uv),
            CLOUD_FACE_FLAT_DOWN => {
                let (x1, z1) = (x0 + 12.0, z0 + 12.0);
                let p = [[x1, 0.0, z0], [x1, 0.0, z1], [x0, 0.0, z1], [x0, 0.0, z0]];
                push_quad(&mut out, p, 0, [0; 4], uv);
            }
            CLOUD_FACE_FLAT_UP => {
                let (x1, z1) = (x0 + 12.0, z0 + 12.0);
                let p = [[x0, 0.0, z0], [x0, 0.0, z1], [x1, 0.0, z1], [x1, 0.0, z0]];
                push_quad(&mut out, p, 0, [0; 4], uv);
            }
            _ => unreachable!("invalid GpuFace face_code {}", self.face_code),
        }
        [out[0], out[1], out[2], out[3]]
    }
}

/// Bit-pack `clouds.png`'s filled cells (1 bit per cell, 8 KiB for 256×256) and return `(words, filled_count)`.
pub fn pack_occupancy_bits(width: u32, height: u32, filled: &[bool]) -> (Vec<u32>, u32) {
    let total = (width as usize)
        .saturating_mul(height as usize)
        .min(filled.len());
    let mut words = vec![0u32; total.div_ceil(32).max(1)];
    let mut count = 0u32;
    for (i, &cell) in filled.iter().take(total).enumerate() {
        if cell {
            words[i >> 5] |= 1u32 << (i & 31);
            count += 1;
        }
    }
    (words, count)
}

/// Vanilla 26.3 fancy neighbour emptiness (`[N, S, W, E]`): east/west wrap by texture height (`CloudRenderer.prepare`).
#[inline]
fn vanilla_empty_neighbors(
    w: i32,
    h: i32,
    filled: impl Fn(i32, i32) -> bool,
    ix: i32,
    iz: i32,
) -> [bool; 4] {
    let ew = |nx: i32| {
        let x = nx.rem_euclid(h);
        x >= w || !filled(x, iz)
    };
    [
        !filled(ix, (iz - 1).rem_euclid(h)),
        !filled(ix, (iz + 1).rem_euclid(h)),
        ew(ix - 1),
        ew(ix + 1),
    ]
}

/// Checked Manhattan diamond candidate count covering `dx² + dz² <= radius²`, or `None` on overflow.
#[inline]
pub(crate) fn checked_manhattan_candidates(radius: i32) -> Option<u32> {
    if radius < 0 {
        return Some(0);
    }
    let r = u64::from(radius as u32);
    let r2_twice = r.checked_mul(r)?.checked_mul(2)?;
    let r_max = r2_twice.isqrt();
    let total = r_max
        .checked_mul(r_max.checked_add(1)?)?
        .checked_mul(2)?
        .checked_add(1)?;
    u32::try_from(total).ok()
}

/// Total Manhattan diamond candidates covering every cell in `dx² + dz² <= radius²`.
#[inline]
pub fn manhattan_candidates(radius: i32) -> u32 {
    checked_manhattan_candidates(radius).expect("cloud radius candidates fit u32")
}

/// Closed-form Manhattan ring bijection (`tid -> (dx, dz)`) matching [`CellIter::new`] and `clouds_gpu.wgsl`.
#[inline]
pub fn manhattan_cell(tid: u32) -> (i32, i32) {
    if tid == 0 {
        return (0, 0);
    }
    let two_t = 2u64 * u64::from(tid) - 1;
    let mut r = (1 + two_t.isqrt()) >> 1;
    if r == 0 {
        r = 1;
    }
    while 2 * r * (r + 1) < u64::from(tid) {
        r += 1;
    }
    while r > 1 && 1 + 2 * (r - 1) * r > u64::from(tid) {
        r -= 1;
    }
    let start = 1 + 2 * (r - 1) * r;
    let k = u64::from(tid) - start;
    let ri = r as i32;
    if k == 0 {
        return (-ri, 0);
    }
    if k == 4 * r - 1 {
        return (ri, 0);
    }
    let km1 = k - 1;
    let dx = -ri + 1 + (km1 >> 1) as i32;
    let z_abs = ri - dx.abs();
    let dz = if (km1 & 1) == 0 { -z_abs } else { z_abs };
    (dx, dz)
}

/// Checked upper bound on faces emitted within `radius` (for sizing GPU buffers), or `None` on overflow.
#[inline]
pub(crate) fn checked_max_faces_upper_bound(
    radius: i32,
    fast: bool,
    inside_layer: bool,
) -> Option<u32> {
    let r = u64::from(radius.max(0) as u32);
    // Gauss circle upper bound: N(r) <= ceil(pi * (r + 1)^2) + 4.
    let rp1 = (r.checked_add(1)?) as f64;
    let circle_f = (std::f64::consts::PI * rp1 * rp1).ceil();
    if !circle_f.is_finite() || circle_f > u64::MAX as f64 {
        return None;
    }
    let circle_cells = (circle_f as u64).checked_add(4)?;
    let faces = if fast {
        circle_cells.checked_mul(2)?
    } else {
        let per_cell = if inside_layer { 4u64 } else { 3u64 };
        circle_cells.checked_mul(per_cell)?.checked_add(54)?
    };
    u32::try_from(faces.max(1)).ok()
}

/// Safe upper bound on the number of faces emitted within `radius` (for sizing GPU buffers).
#[inline]
pub fn max_faces_upper_bound(radius: i32, fast: bool, inside_layer: bool) -> u32 {
    checked_max_faces_upper_bound(radius, fast, inside_layer)
        .expect("cloud face upper bound fits u32")
}

/// Per-frame O(1) GPU cloud dispatch parameters (`snap = 1`, exact vanilla 26.3 origin and radius).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GpuState {
    pub origin_x: i32,
    pub origin_z: i32,
    pub width: u32,
    pub height: u32,
    pub radius: i32,
    pub fast: bool,
    pub show_up: bool,
    pub show_down: bool,
}

/// CPU reference mirror of `clouds_gpu.wgsl` in exact [`manhattan_cell`] ring order.
pub fn reference_gpu_faces(
    input: &Input<'_>,
    frustum: Option<&sunrise_render_core::frustum::Frustum>,
) -> Vec<GpuFace> {
    let (w, h, filled) = input.texture;
    if *w == 0 || *h == 0 || filled.is_empty() {
        return Vec::new();
    }
    let (words, filled_count) = pack_occupancy_bits(*w, *h, filled);
    if filled_count == 0 {
        return Vec::new();
    }
    let (state, uniform) = input.gpu_state();
    let (wi, hi) = (state.width as i32, state.height as i32);
    let bit_at = |ix: i32, iz: i32| -> bool {
        let bit_idx = iz as usize * state.width as usize + ix as usize;
        ((words[bit_idx >> 5] >> (bit_idx & 31)) & 1) != 0
    };
    let r2 = state.radius * state.radius;
    let off = uniform.offset();
    let total = manhattan_candidates(state.radius);
    let mut out = Vec::new();
    for tid in 0..total {
        let (dx, dz) = manhattan_cell(tid);
        if dx * dx + dz * dz > r2 {
            continue;
        }
        if let Some(f) = frustum {
            let min = glam::Vec3::new(dx as f32 * 12.0 + off[0], off[1], dz as f32 * 12.0 + off[2]);
            let max = glam::Vec3::new(
                (dx + 1) as f32 * 12.0 + off[0],
                off[1] + if state.fast { 0.0 } else { 4.0 },
                (dz + 1) as f32 * 12.0 + off[2],
            );
            if !f.intersects(min, max) {
                continue;
            }
        }
        let ix = (state.origin_x + dx).rem_euclid(wi);
        let iz = (state.origin_z + dz).rem_euclid(hi);
        if !bit_at(ix, iz) {
            continue;
        }
        if state.fast {
            out.push(GpuFace::pack(dx, dz, CLOUD_FACE_FLAT_DOWN));
            out.push(GpuFace::pack(dx, dz, CLOUD_FACE_FLAT_UP));
            continue;
        }
        let empty = vanilla_empty_neighbors(wi, hi, bit_at, ix, iz);
        let mut mask = 0u16;
        if state.show_up {
            mask |= 1 << 1;
        }
        if state.show_down {
            mask |= 1;
        }
        if dz > 0 && empty[0] {
            mask |= 1 << 2;
        }
        if dz < 0 && empty[1] {
            mask |= 1 << 3;
        }
        if dx > 0 && empty[2] {
            mask |= 1 << 4;
        }
        if dx < 0 && empty[3] {
            mask |= 1 << 5;
        }
        if dx.abs() <= 1 && dz.abs() <= 1 {
            mask |= 63 << 6;
        }
        for d in [1u32, 0, 2, 3, 4, 5] {
            if mask & (1 << d) != 0 {
                out.push(GpuFace::pack(dx, dz, d));
            }
        }
        if mask >> 6 != 0 {
            for d in 0u32..6 {
                if mask & (1 << (d + 6)) != 0 {
                    out.push(GpuFace::pack(dx, dz, 6 + d));
                }
            }
        }
    }
    out
}

/// How far the clouds have drifted, in ticks: the game time within one trip across the cloud
/// texture (`width` cells of 400 ticks), plus the partial tick (`CloudRenderer.prepare`).
pub fn drift(time: i64, partial_tick: f64, width: u32) -> f64 {
    time.rem_euclid(i64::from(width) * 400) as f64 + partial_tick
}

impl Input<'_> {
    /// Exact vanilla `snap = 1` cell origin, layer visibility flags, and uniform for GPU clouds.
    pub(crate) fn gpu_state(&self) -> (GpuState, Uniform) {
        let (key, uniform) = self.state(1);
        let (w, h, _) = self.texture;
        let origin_x = if *w == 0 {
            0
        } else {
            key.cell_x.rem_euclid(i64::from(*w)) as i32
        };
        let origin_z = if *h == 0 {
            0
        } else {
            key.cell_z.rem_euclid(i64::from(*h)) as i32
        };
        (
            GpuState {
                origin_x,
                origin_z,
                width: *w,
                height: *h,
                radius: key.radius,
                fast: key.fast,
                show_up: key.top,
                show_down: key.bottom,
            },
            uniform,
        )
    }

    /// The mesh around the camera's cell snapped to `snap` cells (1: vanilla's own mesh, which a
    /// pack's `core/clouds` shader reads).
    fn state(&self, snap: i64) -> (MeshKey, Uniform) {
        let (w, h, _) = self.texture;
        // CloudRenderer.prepare's float arithmetic: the drift in ticks is a float (the game time's
        // remainder plus the partial tick), times the float speed, then widened.
        let offset = (self.time % (i64::from(*w) * 400)) as f32 + self.partial_tick as f32;
        let mut x = self.camera.x + f64::from(offset * 0.030_000_001_f32);
        // Vanilla adds 3.96 as a double literal written from the float: 3.9600000381469727.
        let mut z = self.camera.z + 3.960_000_038_146_972_7;
        let (tw, th) = (f64::from(*w) * 12.0, f64::from(*h) * 12.0);
        x -= (x / tw).floor() * tw;
        z -= (z / th).floor() * th;
        let cell_x = (x / 12.0).floor() as i64 / snap * snap;
        let cell_z = (z / 12.0).floor() as i64 / snap * snap;
        // `prepare`'s bottomY is a float (the cloud height attribute's), widened to subtract
        // the camera's double y, then narrowed again.
        let bottom = (f64::from(self.height) - self.camera.y) as f32;
        // The inward faces of the 3x3 cells around the camera are only seen from inside the
        // layer; outside it they are back-facing, so the mesh need not follow the camera there.
        let inside_layer = bottom <= 0.0 && bottom + 4.0 >= 0.0;
        let (sub_x, sub_z) = if inside_layer {
            (
                (x / 12.0).floor() as i32 - cell_x as i32,
                (z / 12.0).floor() as i32 - cell_z as i32,
            )
        } else {
            (0, 0)
        };
        let key = MeshKey {
            cell_x,
            cell_z,
            // One more ring than the range, for the cells the snapped origin can uncover.
            radius: radius_cells(self.range) + if snap > 1 { snap as i32 } else { 0 },
            fast: self.fast,
            top: bottom <= 0.0,
            bottom: bottom + 4.0 >= 0.0,
            sub_x,
            sub_z,
        };
        let colors = [1.0, 0.7, 0.8, 0.9].map(|shade| {
            let [r, g, b, a] = self.color;
            [r * shade, g * shade, b * shade, a]
                .map(|v| (v.clamp(0.0, 1.0) * 255.0) as u8 as f32 / 255.0)
        });
        (
            key,
            Uniform {
                offset: [
                    -(x - cell_x as f64 * 12.0) as f32,
                    bottom,
                    -(z - cell_z as f64 * 12.0) as f32,
                    0.0,
                ],
                colors,
                uv: [self.uv[0], self.uv[1], 0.0, 0.0],
            },
        )
    }
}

/// Edge length of a frustum-culling tile, in cloud cells (`16 * 12 = 192` blocks).
const TILE_CELLS: i32 = 16;
/// Shift so tile `(0, 0)` spans `[-6, +10)` in both axes, centering the camera's
/// `[0, SNAP_CELLS)` snapped-origin window with 6 cells of margin to every tile
/// boundary. Every ray from inside `[0, 4) × [0, 4)` therefore crosses tile
/// boundaries in strictly ascending `|tx| + |tz|` ring order, matching vanilla's
/// nearest-first cell order along every ray.
const TILE_OFFSET: i32 = (TILE_CELLS - SNAP_CELLS as i32) / 2;

#[derive(Clone, Copy, Debug)]
struct TileLayout {
    min_x: f32,
    max_x: f32,
    min_z: f32,
    max_z: f32,
    start: usize,
    end: usize,
}

/// One spatial tile of emitted cloud quads in [`Mesh::vertices`], in local
/// snapped-origin coordinates before adding [`Uniform::offset`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct CloudTile {
    pub min_x: f32,
    pub max_x: f32,
    pub min_z: f32,
    pub max_z: f32,
    pub first_quad: u32,
    pub quad_count: u32,
}

/// The cloud cells around a snapped origin, rebuilt when the key changes: once every
/// [`SNAP_CELLS`] cells the camera crosses, and every cell while the camera is inside the
/// layer, where the inward faces follow it. The renderer copies the vertices to the GPU on
/// a rebuild, which is why the origin snaps at all.
#[derive(Default)]
pub(crate) struct Mesh {
    key: Option<MeshKey>,
    cells: Vec<(i32, i32)>,
    tile_layout: Vec<TileLayout>,
    cached_radius: Option<i32>,
    pub tiles: Vec<CloudTile>,
    /// The last built mesh, until the renderer has uploaded it and calls
    /// [`Mesh::release_vertices`]; the draw reads [`Mesh::vertex_count`] (#7430).
    pub vertices: Vec<crate::mesher::Vertex>,
    /// How many vertices the last build made, kept after the vertices are released.
    vertex_count: usize,
}

#[inline(always)]
fn push_quad(
    vertices: &mut Vec<crate::mesher::Vertex>,
    p: [[f32; 3]; 4],
    shade: u32,
    normal: [i8; 4],
    uv: [f32; 2],
) {
    for pos in p {
        vertices.push(crate::mesher::Vertex {
            normal,
            pos,
            uv,
            layer: 4,
            color: u32::MAX,
            light: shade,
            glint_uv: [0.0, 0.0],
        });
    }
}

#[inline(always)]
fn emit_face(
    vertices: &mut Vec<crate::mesher::Vertex>,
    direction: usize,
    inside: bool,
    x0: f32,
    z0: f32,
    uv: [f32; 2],
) {
    let x1 = x0 + 12.0;
    let z1 = z0 + 12.0;
    const Y0: f32 = 0.0;
    const Y1: f32 = 4.0;
    let (p, shade, normal) = match direction {
        0 => (
            [[x1, Y0, z0], [x1, Y0, z1], [x0, Y0, z1], [x0, Y0, z0]],
            1,
            [0, -127, 0, 0],
        ),
        1 => (
            [[x0, Y1, z0], [x0, Y1, z1], [x1, Y1, z1], [x1, Y1, z0]],
            0,
            [0, 127, 0, 0],
        ),
        2 => (
            [[x0, Y0, z0], [x0, Y1, z0], [x1, Y1, z0], [x1, Y0, z0]],
            2,
            [0, 0, -127, 0],
        ),
        3 => (
            [[x1, Y0, z1], [x1, Y1, z1], [x0, Y1, z1], [x0, Y0, z1]],
            2,
            [0, 0, 127, 0],
        ),
        4 => (
            [[x0, Y0, z1], [x0, Y1, z1], [x0, Y1, z0], [x0, Y0, z0]],
            3,
            [-127, 0, 0, 0],
        ),
        _ => (
            [[x1, Y0, z0], [x1, Y1, z0], [x1, Y1, z1], [x1, Y0, z1]],
            3,
            [127, 0, 0, 0],
        ),
    };
    if inside {
        push_quad(
            vertices,
            [p[3], p[2], p[1], p[0]],
            shade,
            normal.map(|c| -c),
            uv,
        );
    } else {
        push_quad(vertices, p, shade, normal, uv);
    }
}

#[inline(always)]
fn emit_faces(
    vertices: &mut Vec<crate::mesher::Vertex>,
    mask: u16,
    x0: f32,
    z0: f32,
    uv: [f32; 2],
) {
    for d in [1, 0, 2, 3, 4, 5] {
        if mask & (1 << d) != 0 {
            emit_face(vertices, d, false, x0, z0, uv);
        }
    }
    if mask >> 6 != 0 {
        for d in 0..6 {
            if mask & (1 << (d + 6)) != 0 {
                emit_face(vertices, d, true, x0, z0, uv);
            }
        }
    }
}

#[inline(always)]
fn emit_flat_cell(vertices: &mut Vec<crate::mesher::Vertex>, x0: f32, z0: f32, uv: [f32; 2]) {
    let x1 = x0 + 12.0;
    let z1 = z0 + 12.0;
    let p = [[x1, 0.0, z0], [x1, 0.0, z1], [x0, 0.0, z1], [x0, 0.0, z0]];
    push_quad(vertices, p, 0, [0; 4], uv);
    push_quad(vertices, [p[3], p[2], p[1], p[0]], 0, [0; 4], uv);
}

impl Mesh {
    /// Returns true only when vertices must be uploaded. Sub-cell motion and
    /// color changes update only the uniform, as in CloudRenderer.prepare.
    pub fn prepare(&mut self, input: &Input<'_>) -> (bool, Uniform) {
        let (key, uniform) = input.state(SNAP_CELLS);
        if self.key.as_ref() == Some(&key) {
            return (false, uniform);
        }
        if self.cached_radius != Some(key.radius) {
            self.rebuild_tile_layout(key.radius);
            self.cached_radius = Some(key.radius);
        }
        self.vertices.clear();
        self.tiles.clear();
        // The last build's size: a rebuild after `release_vertices` allocates once.
        self.vertices.reserve(self.vertex_count);

        let (w, h, tex_cells) = input.texture;
        let (cell_x, cell_z) = (key.cell_x, key.cell_z);
        let bottom = uniform.offset[1];
        let uv = input.uv;

        let (w_i64, h_i64) = (i64::from(*w), i64::from(*h));
        let (wi, hi) = (*w as i32, *h as i32);
        let cell_filled = |ix: i32, iz: i32| tex_cells[(iz * wi + ix) as usize];

        for layout in &self.tile_layout {
            let first_quad = (self.vertices.len() / 4) as u32;
            for &(dx, dz) in &self.cells[layout.start..layout.end] {
                let (dx_i64, dz_i64) = (i64::from(dx), i64::from(dz));
                let ix = (cell_x + dx_i64).rem_euclid(w_i64) as i32;
                let iz = (cell_z + dz_i64).rem_euclid(h_i64) as i32;
                if !cell_filled(ix, iz) {
                    continue;
                }
                let x0 = dx as f32 * 12.0;
                let z0 = dz as f32 * 12.0;

                if input.fast {
                    emit_flat_cell(&mut self.vertices, x0, z0, uv);
                    continue;
                }

                let mask = face_mask(
                    dx - key.sub_x,
                    dz - key.sub_z,
                    bottom,
                    vanilla_empty_neighbors(wi, hi, cell_filled, ix, iz),
                );
                emit_faces(&mut self.vertices, mask, x0, z0, uv);
            }
            let quad_count = (self.vertices.len() / 4) as u32 - first_quad;
            if quad_count > 0 {
                self.tiles.push(CloudTile {
                    min_x: layout.min_x,
                    max_x: layout.max_x,
                    min_z: layout.min_z,
                    max_z: layout.max_z,
                    first_quad,
                    quad_count,
                });
            }
        }

        self.key = Some(key);
        self.vertex_count = self.vertices.len();
        (true, uniform)
    }

    fn rebuild_tile_layout(&mut self, radius: i32) {
        let mut buckets: std::collections::BTreeMap<(i32, i32, i32), Vec<(i32, i32)>> =
            std::collections::BTreeMap::new();
        for (dx, dz) in self::cells(radius) {
            let tx = (dx + TILE_OFFSET).div_euclid(TILE_CELLS);
            let tz = (dz + TILE_OFFSET).div_euclid(TILE_CELLS);
            let ring = tx.abs() + tz.abs();
            buckets.entry((ring, tx, tz)).or_default().push((dx, dz));
        }
        self.cells.clear();
        self.tile_layout.clear();
        for (_, group) in buckets {
            let start = self.cells.len();
            let (mut min_dx, mut max_dx) = (i32::MAX, i32::MIN);
            let (mut min_dz, mut max_dz) = (i32::MAX, i32::MIN);
            for &(dx, dz) in &group {
                min_dx = min_dx.min(dx);
                max_dx = max_dx.max(dx);
                min_dz = min_dz.min(dz);
                max_dz = max_dz.max(dz);
            }
            self.cells.extend_from_slice(&group);
            let end = self.cells.len();
            self.tile_layout.push(TileLayout {
                min_x: min_dx as f32 * 12.0,
                max_x: (max_dx + 1) as f32 * 12.0,
                min_z: min_dz as f32 * 12.0,
                max_z: (max_dz + 1) as f32 * 12.0,
                start,
                end,
            });
        }
    }

    /// Collect coalesced index ranges (`first_quad * 6..end_quad * 6`) for every
    /// tile whose shifted AABB intersects `frustum`.
    pub(crate) fn visible_ranges(
        &self,
        frustum: &sunrise_render_core::frustum::Frustum,
        offset: [f32; 3],
        out: &mut Vec<std::ops::Range<u32>>,
    ) {
        out.clear();
        let min_y = offset[1];
        let max_y = offset[1] + 4.0;
        for tile in &self.tiles {
            let min = glam::Vec3::new(tile.min_x + offset[0], min_y, tile.min_z + offset[2]);
            let max = glam::Vec3::new(tile.max_x + offset[0], max_y, tile.max_z + offset[2]);
            if !frustum.intersects(min, max) {
                continue;
            }
            let start = tile.first_quad * 6;
            let end = (tile.first_quad + tile.quad_count) * 6;
            if let Some(prev) = out.last_mut()
                && prev.end == start
            {
                prev.end = end;
            } else {
                out.push(start..end);
            }
        }
    }

    /// The vertices of the mesh the last build made, which the draw reads whether or not the
    /// CPU copy is still held.
    pub fn vertex_count(&self) -> usize {
        self.vertex_count
    }

    /// Give back the CPU copy of the vertices once the GPU buffer holds them (#7430). An
    /// unchanged key keeps drawing the uploaded buffer; the next rebuild makes them again.
    pub fn release_vertices(&mut self) {
        self.vertices = Vec::new();
    }
}

/// The cloud texture's pixel vanilla 26.3's `CloudRenderer.prepare` asks for outside the image
/// (`NativeImage.getPixel`'s message: `(x, y) outside of image bounds (width, height)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutsideImage {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl std::fmt::Display for OutsideImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            x,
            y,
            width,
            height,
        } = self;
        write!(f, "({x}, {y}) outside of image bounds ({width}, {height})")
    }
}

/// Where `CloudRenderer.prepare` would read past a cloud texture: it packs each filled cell's
/// north, east, south and west neighbours, rows first, and wraps east and west by the texture's
/// *height*. A texture no wider than tall is read inside; one taller than wide is read outside
/// for a filled cell in its first column (west) or its last (east), and vanilla's `getPixel`
/// throws there: the reload fails and every selected pack is dropped. The first such pixel, as
/// vanilla meets it, or none.
pub fn outside_image(texture: &(u32, u32, Vec<bool>)) -> Option<OutsideImage> {
    let (w, h, filled) = texture;
    let (wi, hi) = (*w as i32, *h as i32);
    for y in 0..hi {
        for x in 0..wi {
            if !filled[(y * wi + x) as usize] {
                continue;
            }
            for nx in [(x + 1).rem_euclid(hi), (x - 1).rem_euclid(hi)] {
                if nx >= wi {
                    return Some(OutsideImage {
                        x: nx,
                        y,
                        width: *w,
                        height: *h,
                    });
                }
            }
        }
    }
    None
}

/// Where the cloud texture is read from.
pub const TEXTURE: &str = "assets/minecraft/textures/environment/clouds.png";

/// A cloud texture vanilla 26.3 would read past ([`outside_image`]): the pixel, named as
/// `NativeImage.getPixel` names it, as the reload's error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refused(pub OutsideImage);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{TEXTURE}: {}", self.0)
    }
}

impl std::error::Error for Refused {}

/// The cloud texture (`textures/environment/clouds.png`) of the resources at `root` as filled
/// cells (alpha 10 or more, `CloudRenderer.isCellEmpty`); one with no such file, or that doesn't
/// decode, has none. One vanilla would read past ([`outside_image`]) is refused: in vanilla
/// `CloudRenderer.prepare` throws, the reload fails and the selected packs are dropped, and the
/// caller's reload fails the same way.
pub fn load(
    root: &crate::resource_source::ResourceSource,
) -> Result<(u32, u32, Vec<bool>), Refused> {
    let texture = root
        .read(TEXTURE)
        .map_err(Into::into)
        .and_then(|bytes| crate::hud::decode_bytes(&bytes))
        .map(|(w, h, px)| {
            (
                w,
                h,
                px.as_chunks::<4>().0.iter().map(|p| p[3] >= 10).collect(),
            )
        })
        .unwrap_or((1, 1, vec![false]));
    match outside_image(&texture) {
        None => Ok(texture),
        Some(pixel) => Err(Refused(pixel)),
    }
}

/// What a pack's `core/clouds` shader reads (`CloudRenderer.prepare` and `buildMesh`): the faces
/// it reads from `CloudFaces` and its `CloudInfo` block; and its programs.
pub mod pack {
    use super::{Input, MeshKey};

    /// `encodeFace`'s flags beside the direction (`clouds.vsh`'s `FLAG_INSIDE_FACE`,
    /// `FLAG_USE_TOP_COLOR`), and `Direction.get3DDataValue`.
    const INSIDE_FACE: i32 = 16;
    const USE_TOP_COLOR: i32 = 32;
    const DOWN: i32 = 0;
    const UP: i32 = 1;
    const NORTH: i32 = 2;
    const SOUTH: i32 = 3;
    const WEST: i32 = 4;
    const EAST: i32 = 5;

    /// A pack's `core/clouds` as vanilla compiles it: for `RenderPipelines.CLOUDS` and
    /// `FLAT_CLOUDS`, and for `OIT_CLOUDS` and `OIT_FLAT_CLOUDS`, one program a stage
    /// (`OitStage`'s order). Vanilla requires them all: a pack whose shader can't make one
    /// fails the load (`hud::RequiredShaderRefused`).
    #[derive(Debug)]
    pub struct Programs {
        pub classic: sunrise_glsl::Translated,
        pub oit: Box<[sunrise_glsl::Translated; 3]>,
    }

    /// What [`faces`] depends on: the camera's cell and side of the layer, the range and the
    /// style, and the cloud texture. `CloudRenderer.prepare` builds its mesh again only when the
    /// cell, the side or the style change.
    #[derive(Debug, PartialEq, Eq)]
    pub struct FacesKey(MeshKey, usize, u32, u32);

    /// The key [`faces`] gives the same faces for.
    pub fn faces_key(input: &Input<'_>) -> FacesKey {
        let (w, h, filled) = input.texture;
        FacesKey(input.state(1).0, filled.as_ptr() as usize, *w, *h)
    }

    /// `CloudInfo` (std140: `CloudColor`, then `CloudOffset`, the camera's place in its cell
    /// negated with the layer's bottom relative to it, then `CellSize`), which follows the
    /// camera every frame. The colour goes through 8 bits a channel, as vanilla's ARGB int.
    pub fn info(input: &Input<'_>) -> [u8; 48] {
        let (_, uniform) = input.state(1);
        let mut info = [0f32; 12];
        info[..4].copy_from_slice(
            &input
                .color
                .map(|v| (v.clamp(0.0, 1.0) * 255.0) as u8 as f32 / 255.0),
        );
        info[4..7].copy_from_slice(&uniform.offset[..3]);
        info[8..11].copy_from_slice(&[12.0, 4.0, 12.0]);
        let mut bytes = [0u8; 48];
        bytes.copy_from_slice(bytemuck::cast_slice(&info));
        bytes
    }

    /// `buildMesh`'s faces, three `R8_SINT` texels each (here one `i32` a texel): the cell's
    /// relative x and z halved, then the direction with its flags, the halves' lost bits in
    /// bits 7 (x) and 6 (z). Cells in `buildMesh`'s rings, nearest first.
    pub fn faces(input: &Input<'_>) -> Vec<i32> {
        let (key, uniform) = input.state(1);
        let (w, h, filled) = input.texture;
        let (w, h) = (*w as i32, *h as i32);
        let empty = |x: i32, y: i32| !filled[(y * w + x) as usize];
        // RelativeCameraPos: above the layer's top, below its bottom, or inside it.
        let bottom = uniform.offset[1];
        let above = bottom + 4.0 < 0.0;
        let below = bottom > 0.0;
        let fancy = !input.fast;
        let radius = key.radius;
        let mut faces = Vec::new();
        let mut encode = |x: i32, z: i32, direction: i32, flags: i32| {
            let dir_and_flags = direction | flags | (x & 1) << 7 | (z & 1) << 6;
            // `(byte)` casts, read back as signed 8-bit texels.
            faces.extend([(x >> 1) as i8, (z >> 1) as i8, dir_and_flags as i8].map(i32::from));
        };
        // tryBuildCell.
        let mut cell = |x: i32, z: i32| {
            let ix = (key.cell_x as i32 + x).rem_euclid(w);
            let iy = (key.cell_z as i32 + z).rem_euclid(h);
            if empty(ix, iy) {
                return;
            }
            if !fancy {
                encode(x, z, DOWN, USE_TOP_COLOR);
                return;
            }
            // The neighbours `CloudRenderer.prepare` packs into a cell, east and west wrapping
            // by the texture's height as vanilla's do; a texture where that leaves the image is
            // refused at load ([`super::outside_image`]).
            let north = empty(ix, (iy - 1).rem_euclid(h));
            let east = empty((ix + 1).rem_euclid(h), iy);
            let south = empty(ix, (iy + 1).rem_euclid(h));
            let west = empty((ix - 1).rem_euclid(h), iy);
            // buildExtrudedCell.
            if !below {
                encode(x, z, UP, 0);
            }
            if !above {
                encode(x, z, DOWN, 0);
            }
            if north && z > 0 {
                encode(x, z, NORTH, 0);
            }
            if south && z < 0 {
                encode(x, z, SOUTH, 0);
            }
            if west && x > 0 {
                encode(x, z, WEST, 0);
            }
            if east && x < 0 {
                encode(x, z, EAST, 0);
            }
            if x.abs() <= 1 && z.abs() <= 1 {
                for direction in [DOWN, UP, NORTH, SOUTH, WEST, EAST] {
                    encode(x, z, direction, INSIDE_FACE);
                }
            }
        };
        // buildMesh's rings, nearest first.
        for (x, z) in super::cells(radius) {
            cell(x, z);
        }
        faces
    }
}

#[cfg(test)]
#[path = "clouds_pack_tests.rs"]
mod pack_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cached_mesh_tracks_geometry_but_not_subcell_motion_or_color() {
        let texture = (8, 8, (0..64).map(|i| i % 3 != 0).collect());
        let mut input = Input {
            texture: &texture,
            uv: [0.5; 2],
            camera: glam::DVec3::new(1.0, 100.0, 1.0),
            time: 0,
            partial_tick: 0.0,
            range: 2,
            fast: false,
            color: [1.0; 4],
            height: CLOUD_HEIGHT,
        };
        let mut mesh = Mesh::default();
        assert!(mesh.prepare(&input).0);
        let vertices = bytemuck::cast_slice::<_, u8>(&mesh.vertices).to_vec();
        let pointer = mesh.vertices.as_ptr();
        for tick in 0..100 {
            input.time = tick;
            input.partial_tick = 0.5;
            input.camera.x = 2.0;
            input.camera.y = 101.0;
            input.color = [0.8, 0.7, 0.6, 0.5];
            let (rebuilt, uniform) = mesh.prepare(&input);
            assert!(!rebuilt);
            assert_eq!(mesh.vertices.as_ptr(), pointer);
            assert_eq!(bytemuck::cast_slice::<_, u8>(&mesh.vertices), vertices);
            assert_eq!(
                uniform.offset[1],
                (f64::from(192.33f32) - input.camera.y) as f32
            );
            assert_eq!(
                uniform.colors[1],
                [0.8 * 0.7, 0.7 * 0.7, 0.6 * 0.7, 0.5].map(|v| (v * 255.0) as u8 as f32 / 255.0)
            );
            for color in uniform.colors {
                assert_eq!(color[3], 127.0 / 255.0);
            }
        }
        // One block into the second snap cell: every case below moves the snapped origin, or
        // another part of the key, so each one rebuilds.
        let far_cell = SNAP_CELLS as f64 * 12.0 + 1.0;
        for (x, y, z, range, fast) in [
            (far_cell, 101.0, 1.0, 2, false),
            (far_cell, 101.0, -5.0, 2, false),
            // Level with the clouds' bottom, the float height vanilla subtracts from.
            (far_cell, f64::from(192.33f32), -5.0, 2, false),
            (far_cell, 196.34, -5.0, 2, false),
            (far_cell, 196.34, -5.0, 3, false),
            (far_cell, 196.34, -5.0, 3, true),
        ] {
            input.camera = glam::DVec3::new(x, y, z);
            input.range = range;
            input.fast = fast;
            assert!(mesh.prepare(&input).0);
            let mut fresh = Mesh::default();
            fresh.prepare(&input);
            assert_eq!(
                bytemuck::cast_slice::<_, u8>(&mesh.vertices),
                bytemuck::cast_slice::<_, u8>(&fresh.vertices)
            );
            assert!(!mesh.prepare(&input).0);
        }
        // Drift alone crosses the snapped origin, even with a stationary camera.
        input.camera = glam::DVec3::new(1.0, 101.0, 1.0);
        input.time = 0;
        input.partial_tick = 0.0;
        assert!(mesh.prepare(&input).0);
        assert!(!mesh.prepare(&input).0);
        // A higher layer, still above the camera, moves only the uniform: its bottom is 250 less
        // the camera's 101.
        input.height = 250.0;
        let (rebuilt, uniform) = mesh.prepare(&input);
        assert!(!rebuilt);
        assert_eq!(uniform.offset[1], 149.0);
        // 400 ticks of drift move the clouds 12 blocks: one whole snap cell.
        input.time = SNAP_CELLS * 400;
        assert!(mesh.prepare(&input).0);
        // Resource reload constructs a new renderer and cache, including empty packs.
        let mut reloaded = Mesh::default();
        let empty = (1, 1, vec![false]);
        input.texture = &empty;
        assert!(reloaded.prepare(&input).0);
        assert!(reloaded.vertices.is_empty());
        assert!(!reloaded.prepare(&input).0);
    }

    /// After the upload the CPU copy is released while the count stays for the draw, an
    /// unchanged key does not rebuild it, and a rebuild after the release makes the same
    /// vertices a fresh mesh does (#7430).
    #[test]
    fn released_vertices_keep_their_count_and_rebuild_the_same() {
        let texture = (8, 8, (0..64).map(|i| i % 3 != 0).collect());
        let mut input = Input {
            texture: &texture,
            uv: [0.0; 2],
            camera: glam::DVec3::new(1.0, 100.0, 1.0),
            time: 0,
            partial_tick: 0.0,
            range: 2,
            fast: false,
            color: [1.0; 4],
            height: CLOUD_HEIGHT,
        };
        let mut mesh = Mesh::default();
        assert!(mesh.prepare(&input).0);
        let count = mesh.vertices.len();
        assert!(count > 0);
        mesh.release_vertices();
        assert_eq!((mesh.vertices.capacity(), mesh.vertex_count()), (0, count));
        assert!(
            !mesh.prepare(&input).0,
            "an unchanged key draws the uploaded buffer"
        );
        assert_eq!(mesh.vertex_count(), count);
        input.time = SNAP_CELLS * 400;
        assert!(mesh.prepare(&input).0);
        let mut fresh = Mesh::default();
        fresh.prepare(&input);
        assert_eq!(mesh.vertex_count(), fresh.vertices.len());
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&mesh.vertices),
            bytemuck::cast_slice::<_, u8>(&fresh.vertices)
        );
    }

    #[test]
    fn a_snap_cell_of_motion_keeps_the_mesh_at_the_same_world_cells() {
        let texture = (8, 8, (0..64).map(|i| i % 3 != 0).collect());
        let mut input = Input {
            texture: &texture,
            uv: [0.5; 2],
            camera: glam::DVec3::new(1.0, 100.0, 1.0),
            time: 0,
            partial_tick: 0.0,
            range: 2,
            fast: false,
            color: [1.0; 4],
            height: CLOUD_HEIGHT,
        };
        // One snap cell, in blocks.
        let cell = SNAP_CELLS as f64 * 12.0;
        let mut mesh = Mesh::default();
        let (rebuilt, uniform) = mesh.prepare(&input);
        assert!(rebuilt);
        // The shader draws a vertex at `camera + position + offset`, so the world cells the
        // cloud covers are `camera` plus this: the same ones anywhere inside a snap cell.
        assert_eq!(input.camera.x as f32 + uniform.offset[0], 0.0);
        for x in [1.5, cell * 0.15, cell * 0.5, cell * 0.75, cell - 1.5] {
            input.camera.x = x;
            let (rebuilt, uniform) = mesh.prepare(&input);
            assert!(!rebuilt, "rebuilt at {x}");
            assert_eq!(input.camera.x as f32 + uniform.offset[0], 0.0);
            // The trailing origin still covers the whole range past the camera.
            let far = mesh
                .vertices
                .iter()
                .map(|v| v.pos[0] + uniform.offset[0])
                .fold(f32::MIN, f32::max);
            assert!(far >= 32.0, "clouds end {far} blocks ahead at {x}");
        }
        // The next snap cell takes the origin with it.
        input.camera.x = cell;
        let (rebuilt, uniform) = mesh.prepare(&input);
        assert!(rebuilt);
        assert_eq!(input.camera.x as f32 + uniform.offset[0], cell as f32);
    }

    #[test]
    fn only_inside_the_layer_does_the_mesh_follow_the_camera_between_snap_cells() {
        let texture = (8, 8, (0..64).map(|i| i % 3 != 0).collect());
        let mut input = Input {
            texture: &texture,
            uv: [0.5; 2],
            camera: glam::DVec3::new(1.0, 101.0, 1.0),
            time: 0,
            partial_tick: 0.0,
            range: 2,
            fast: false,
            color: [1.0; 4],
            height: CLOUD_HEIGHT,
        };
        let mut mesh = Mesh::default();
        assert!(mesh.prepare(&input).0);
        // Below the layer, cells crossed inside one snap cell change nothing visible.
        for (x, z) in [(11.9, 11.9), (24.0, 12.0), (35.5, 23.9)] {
            input.camera.x = x;
            input.camera.z = z;
            assert!(
                !mesh.prepare(&input).0,
                "rebuilt at {x},{z} below the layer"
            );
        }
        // Inside it, the inward faces around the camera do move with its own cell.
        input.camera.y = 194.0;
        assert!(mesh.prepare(&input).0);
        input.camera.x = 12.0;
        assert!(mesh.prepare(&input).0);
        input.camera.y = 101.0;
        assert!(mesh.prepare(&input).0);
    }

    #[test]
    fn settings_and_packed_alpha_gate_clouds() {
        for mode in ["false", "fast", "true"] {
            assert_eq!(visible(mode, 1.0), mode != "false");
            assert!(!visible(mode, 0.0));
            assert!(!visible(mode, 0.5 / 255.0));
        }
        assert!(visible("fast", 1.0 / 255.0));
    }

    #[test]
    fn fast_cells_are_flat_at_the_bottom_and_visible_from_both_sides() {
        for bottom in [-10.0, 0.0, 10.0] {
            let [down, up] = flat_cell(-3.0, 7.0, bottom);
            assert_eq!(
                down,
                [
                    [9.0, bottom, 7.0],
                    [9.0, bottom, 19.0],
                    [-3.0, bottom, 19.0],
                    [-3.0, bottom, 7.0],
                ]
            );
            assert_eq!(up, [down[3], down[2], down[1], down[0]]);
            for (quad, sign) in [(down, -1.0), (up, 1.0)] {
                let [a, b, c] = [quad[0], quad[1], quad[2]].map(glam::Vec3::from_array);
                assert!((b - a).cross(c - a).y * sign > 0.0);
            }
        }
    }

    #[test]
    fn cells_are_nearest_first_and_unique() {
        let cells: Vec<_> = cells(2).collect();
        assert_eq!(cells[0], (0, 0));
        assert_eq!(cells.len(), 13);
        assert!(
            cells
                .windows(2)
                .all(|w| w[0].0.abs() + w[0].1.abs() <= w[1].0.abs() + w[1].1.abs())
        );
        assert_eq!(
            cells.iter().collect::<std::collections::HashSet<_>>().len(),
            cells.len()
        );
    }
    #[test]
    fn only_camera_facing_exterior_faces() {
        assert_eq!(face_mask(2, 2, 10.0, [true; 4]), 1 | 4 | 16);
        assert_eq!(face_mask(-2, -2, -5.0, [true; 4]), 2 | 8 | 32);
        assert_eq!(face_mask(2, 2, 0.0, [false; 4]), 3);
    }
    #[test]
    fn cloud_distance_sets_the_radius() {
        assert_eq!(radius_cells(2), 3);
        assert_eq!(radius_cells(12), 16);
        assert_eq!(radius_cells(128), 171);
    }
    #[test]
    fn connected_cells_have_no_exterior_walls() {
        assert_eq!(face_mask(2, 2, 10.0, [false; 4]), 1);
    }
    #[test]
    fn nearby_cells_keep_inward_faces_for_camera_inside_clouds() {
        assert_eq!(face_mask(0, 0, 0.0, [false; 4]), 3 | (63 << 6));
    }

    #[test]
    fn cloud_tiles_cover_all_quads_and_frustum_cull_behind_camera() {
        let texture = (32, 32, vec![true; 32 * 32]);
        let input = Input {
            texture: &texture,
            uv: [0.5, 0.5],
            camera: glam::DVec3::new(0.0, 120.0, 0.0),
            time: 0,
            partial_tick: 0.0,
            range: 32,
            fast: false,
            color: [1.0, 1.0, 1.0, 0.8],
            height: CLOUD_HEIGHT,
        };
        let mut mesh = Mesh::default();
        let (rebuilt, uniform) = mesh.prepare(&input);
        assert!(rebuilt);
        let total_quads = (mesh.vertices.len() / 4) as u32;
        assert!(total_quads > 0);
        assert_eq!(
            mesh.tiles.iter().map(|t| t.quad_count).sum::<u32>(),
            total_quads
        );
        // Looking straight along +Z with a 70-degree vertical FOV: roughly half
        // the sky (behind -Z) must be culled while forward tiles remain visible.
        let view = crate::gfx::View::screen(0.0, 0.0, 70.0, 16.0 / 9.0, 4096.0);
        let frustum = sunrise_render_core::frustum::Frustum::from_planes(
            sunrise_render_core::frustum::frustum_planes_from_view_proj(
                view.view_proj(glam::Mat4::IDENTITY),
            ),
        );
        let mut ranges = Vec::new();
        mesh.visible_ranges(&frustum, uniform.offset(), &mut ranges);
        let visible_indices: u32 = ranges.iter().map(|r| r.end - r.start).sum();
        let total_indices = total_quads * 6;
        assert!(
            visible_indices > 0,
            "forward cloud tiles must remain visible"
        );
        assert!(
            visible_indices < total_indices / 2,
            "expected >50% of cloud indices culled, kept {visible_indices}/{total_indices}"
        );

        // Every individual quad whose shifted AABB intersects the frustum must be
        // included in `visible_ranges` (zero false culls).
        let off = glam::Vec3::from_array(uniform.offset());
        let mut kept = vec![false; total_quads as usize];
        for r in &ranges {
            assert_eq!(r.start % 6, 0);
            assert_eq!(r.end % 6, 0);
            for q in (r.start / 6)..(r.end / 6) {
                kept[q as usize] = true;
            }
        }
        for (q, quad) in mesh.vertices.as_chunks::<4>().0.iter().enumerate() {
            let mut qmin = glam::Vec3::splat(f32::INFINITY);
            let mut qmax = glam::Vec3::splat(f32::NEG_INFINITY);
            for v in quad {
                let p = glam::Vec3::from_array(v.pos) + off;
                qmin = qmin.min(p);
                qmax = qmax.max(p);
            }
            if frustum.intersects(qmin, qmax) {
                assert!(kept[q], "visible quad {q} ({qmin:?}..{qmax:?}) was culled");
            }
        }
    }

    /// Not a vanilla comparison: the reference is the untiled mesh's own order (cells in rings
    /// around the snapped origin), which the tiled mesh must reproduce along every ray.
    #[test]
    #[ignore = "daily"]
    fn tiled_cloud_draw_order_matches_the_untiled_snapped_origin_order_along_every_ray() {
        // Checkerboard-plus-stripes cloud texture so adjacent cells have distinct
        // exterior side faces that overlap along shallow rays.
        let mut cells_tex = vec![false; 32 * 32];
        for z in 0..32 {
            for x in 0..32 {
                cells_tex[z * 32 + x] = ((x + z) & 1 == 0) || (x % 5 == 0);
            }
        }
        let texture = (32u32, 32u32, cells_tex);
        let filled =
            |cx: i64, cz: i64| texture.2[(cz.rem_euclid(32) * 32 + cx.rem_euclid(32)) as usize];

        // Ray-quad intersection (double-sided for fast, front-facing for fancy, matching
        // GPU CCW back-face culling with vertex order p0,p1,p2 / p0,p2,p3).
        let ray_hit_quad =
            |dir: glam::Vec3, quad: &[crate::mesher::Vertex; 4], off: glam::Vec3| -> Option<f32> {
                let p0 = glam::Vec3::from_array(quad[0].pos) + off;
                let p1 = glam::Vec3::from_array(quad[1].pos) + off;
                let p2 = glam::Vec3::from_array(quad[2].pos) + off;
                let p3 = glam::Vec3::from_array(quad[3].pos) + off;
                let tri = |a: glam::Vec3, b: glam::Vec3, c: glam::Vec3| -> Option<f32> {
                    let e1 = b - a;
                    let e2 = c - a;
                    let h = dir.cross(e2);
                    let det = e1.dot(h);
                    if det.abs() < 1e-7 {
                        return None;
                    }
                    let inv = 1.0 / det;
                    let s = -a;
                    let u = inv * s.dot(h);
                    if !(0.0..=1.0).contains(&u) {
                        return None;
                    }
                    let q = s.cross(e1);
                    let v = inv * dir.dot(q);
                    if v < 0.0 || u + v > 1.0 {
                        return None;
                    }
                    let t = inv * e2.dot(q);
                    (t > 1e-4).then_some(t)
                };
                tri(p0, p1, p2).or_else(|| tri(p0, p2, p3))
            };

        // Software depth-buffered alpha blend matching the classic cloud pipeline
        // (`depth_write: true`, `depth_compare: GreaterEqual` in reversed-Z, i.e. nearer
        // `t` passes and overwrites depth).
        let trace_ray = |dir: glam::Vec3,
                         verts: &[crate::mesher::Vertex],
                         off: glam::Vec3,
                         colors: &[[f32; 4]; 4]|
         -> [f32; 3] {
            let mut best_t = f32::INFINITY;
            let mut rgb = [0.2f32, 0.4, 0.8];
            for quad in verts.as_chunks::<4>().0 {
                if let Some(t) = ray_hit_quad(dir, quad, off)
                    && t <= best_t + 1e-5
                {
                    best_t = t;
                    let c = colors[quad[0].light as usize];
                    let a = c[3];
                    for i in 0..3 {
                        rgb[i] = c[i] * a + rgb[i] * (1.0 - a);
                    }
                }
            }
            rgb
        };

        // Test camera positions across the full [0, SNAP_CELLS) window (including right
        // at snap boundaries and both below and inside the cloud layer).
        for &(cam_x, cam_y, cam_z) in &[
            (0.05, 185.0, 0.05),
            (47.95, 185.0, 0.05),
            (47.95, 185.0, 47.95),
            (24.0, 194.0, 24.0),
            (47.95, 202.0, 12.0),
        ] {
            let input = Input {
                texture: &texture,
                uv: [0.5, 0.5],
                camera: glam::DVec3::new(cam_x, cam_y, cam_z),
                time: 0,
                partial_tick: 0.0,
                range: 16,
                fast: false,
                color: [1.0, 1.0, 1.0, 0.8],
                height: CLOUD_HEIGHT,
            };
            let mut mesh = Mesh::default();
            let (_, uniform) = mesh.prepare(&input);
            let (key, _) = input.state(SNAP_CELLS);
            let off = glam::Vec3::from_array(uniform.offset());

            // Build the untiled snapped-origin cell-ring reference with the exact same MeshKey.
            let mut untiled_verts = Vec::new();
            for (dx, dz) in self::cells(key.radius) {
                let (cx, cz) = (key.cell_x + i64::from(dx), key.cell_z + i64::from(dz));
                if !filled(cx, cz) {
                    continue;
                }
                let mask = face_mask(
                    dx - key.sub_x,
                    dz - key.sub_z,
                    uniform.offset[1],
                    [
                        !filled(cx, cz - 1),
                        !filled(cx, cz + 1),
                        !filled(cx - 1, cz),
                        !filled(cx + 1, cz),
                    ],
                );
                emit_faces(
                    &mut untiled_verts,
                    mask,
                    dx as f32 * 12.0,
                    dz as f32 * 12.0,
                    input.uv,
                );
            }

            let y_dirs: &[f32] = if cam_y < f64::from(CLOUD_HEIGHT) {
                &[0.03, 0.08, 0.25]
            } else if cam_y > f64::from(CLOUD_HEIGHT) + 4.0 {
                &[-0.03, -0.08, -0.25]
            } else {
                &[-0.02, 0.0, 0.02]
            };
            for &dy in y_dirs {
                for deg in (0..360).step_by(15) {
                    let rad = (deg as f32).to_radians();
                    let dir = glam::Vec3::new(rad.cos(), dy, rad.sin()).normalize();
                    let got = trace_ray(dir, &mesh.vertices, off, &uniform.colors);
                    let want = trace_ray(dir, &untiled_verts, off, &uniform.colors);
                    for c in 0..3 {
                        assert!(
                            (got[c] - want[c]).abs() < 1e-5,
                            "cam ({cam_x},{cam_y},{cam_z}) deg={deg} dy={dy}: got {got:?} != untiled order {want:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn manhattan_bijection_matches_cell_iter_across_radii() {
        for radius in [0, 1, 2, 3, 4, 8, 16, 43, 86, 171] {
            let expected: Vec<(i32, i32)> = cells(radius).collect();
            let r2 = radius * radius;
            let actual: Vec<(i32, i32)> = (0..manhattan_candidates(radius))
                .map(manhattan_cell)
                .filter(|&(dx, dz)| dx * dx + dz * dz <= r2)
                .collect();
            assert_eq!(actual, expected, "radius {radius}");
        }
    }

    #[test]
    fn occupancy_bit_packing_size_and_wrapping() {
        let mut raw = vec![false; 256 * 256];
        for i in (0..raw.len()).step_by(3) {
            raw[i] = true;
        }
        let (words, filled_count) = pack_occupancy_bits(256, 256, &raw);
        assert_eq!(words.len() * 4, 8192, "256x256 clouds.png packs to 8 KiB");
        assert_eq!(filled_count as usize, raw.iter().filter(|&&b| b).count());
        for (i, &want) in raw.iter().enumerate() {
            let got = ((words[i >> 5] >> (i & 31)) & 1) != 0;
            assert_eq!(got, want, "bit {i}");
        }

        // Non-power-of-two texture and empty texture.
        let non_pow2 = (0..(17 * 29)).map(|i| (i * 7) % 5 == 0).collect::<Vec<_>>();
        let (np_words, np_count) = pack_occupancy_bits(17, 29, &non_pow2);
        assert_eq!(np_count as usize, non_pow2.iter().filter(|&&b| b).count());
        for (i, &want) in non_pow2.iter().enumerate() {
            assert_eq!(((np_words[i >> 5] >> (i & 31)) & 1) != 0, want);
        }

        let (empty_words, empty_count) = pack_occupancy_bits(1, 1, &[false]);
        assert_eq!(empty_count, 0);
        assert_eq!(empty_words, vec![0]);
    }

    #[test]
    fn gpu_cloud_faces_match_vanilla_cpu_reference_fast_and_fancy() {
        let wide = (
            32u32,
            24u32,
            (0..32 * 24)
                .map(|i| {
                    let (x, z) = (i % 32, i / 32);
                    ((x + z) & 1 == 0) || (x % 5 == 0)
                })
                .collect::<Vec<_>>(),
        );
        let tall_inner = (
            24u32,
            32u32,
            (0..24 * 32)
                .map(|i| {
                    let (x, z) = (i % 24, i / 24);
                    x > 0 && x + 1 < 24 && (((x + z) & 1 == 0) || (z % 5 == 0))
                })
                .collect::<Vec<_>>(),
        );
        let square = (
            24u32,
            24u32,
            (0..24 * 24)
                .map(|i| ((i % 24 + i / 24) & 1 == 0) || (i % 7 == 0))
                .collect::<Vec<_>>(),
        );
        let narrow_wide = (
            4u32,
            2u32,
            vec![false, true, true, false, false, false, false, false],
        );
        let uv = [0.375, 0.625];

        for (name, texture) in [
            ("square", &square),
            ("wide", &wide),
            ("tall_inner", &tall_inner),
            ("wide_4x2", &narrow_wide),
        ] {
            assert_eq!(
                outside_image(texture),
                None,
                "{name} must be valid in vanilla"
            );
            for &fast in &[false, true] {
                for &(cam_x, cam_y, cam_z, time, partial) in &[
                    (-5000.3, 120.0, -3210.7, 123_456i64, 0.75),
                    (15.2, f64::from(CLOUD_HEIGHT), 27.8, 0, 0.0),
                    (99_999.7, f64::from(CLOUD_HEIGHT) + 2.0, -44.1, 9_999, 0.25),
                    (-1.0, f64::from(CLOUD_HEIGHT) + 4.0, 0.0, 400, 0.5),
                    (400.0, 260.0, 800.0, 77_777, 0.9),
                ] {
                    let input = Input {
                        texture,
                        uv,
                        camera: glam::DVec3::new(cam_x, cam_y, cam_z),
                        time,
                        partial_tick: partial,
                        range: 6,
                        fast,
                        color: [0.95, 0.9, 0.85, 0.8],
                        height: CLOUD_HEIGHT,
                    };
                    let gpu_faces = reference_gpu_faces(&input, None);
                    // Compare directly against `clouds::pack::faces` (the vanilla 26.3 face encoder).
                    let pack_raw = pack::faces(&input);
                    let mut vanilla_faces = Vec::new();
                    for chunk in pack_raw.as_chunks::<3>().0 {
                        let flags = chunk[2] as i8 as u8;
                        let dx = (chunk[0] << 1) | i32::from((flags >> 7) & 1);
                        let dz = (chunk[1] << 1) | i32::from((flags >> 6) & 1);
                        if fast {
                            vanilla_faces.push(GpuFace::pack(dx, dz, CLOUD_FACE_FLAT_DOWN));
                            vanilla_faces.push(GpuFace::pack(dx, dz, CLOUD_FACE_FLAT_UP));
                        } else {
                            let dir = u32::from(flags & 7);
                            let inside = (flags & 16) != 0;
                            vanilla_faces.push(GpuFace::pack(
                                dx,
                                dz,
                                if inside { 6 + dir } else { dir },
                            ));
                        }
                    }
                    assert_eq!(
                        gpu_faces, vanilla_faces,
                        "{name} fast={fast} cam=({cam_x},{cam_y},{cam_z}) time={time}"
                    );
                }
            }
        }
    }

    #[test]
    fn gpu_cloud_frustum_cull_has_zero_false_culls_and_preserves_ring_order() {
        let texture = (32, 32, vec![true; 32 * 32]);
        let input = Input {
            texture: &texture,
            uv: [0.5, 0.5],
            camera: glam::DVec3::new(3.2, 120.0, -7.4),
            time: 100,
            partial_tick: 0.25,
            range: 32,
            fast: false,
            color: [1.0, 1.0, 1.0, 0.8],
            height: CLOUD_HEIGHT,
        };
        let (_, uniform) = input.gpu_state();
        let off = glam::Vec3::from_array(uniform.offset());
        let view = crate::gfx::View::screen(0.0, 0.0, 70.0, 16.0 / 9.0, 4096.0);
        let frustum = sunrise_render_core::frustum::Frustum::from_planes(
            sunrise_render_core::frustum::frustum_planes_from_view_proj(
                view.view_proj(glam::Mat4::IDENTITY),
            ),
        );

        let all_faces = reference_gpu_faces(&input, None);
        let culled_faces = reference_gpu_faces(&input, Some(&frustum));
        assert!(!culled_faces.is_empty());
        assert!(
            culled_faces.len() < all_faces.len() / 2,
            "expected >50% culled, kept {}/{}",
            culled_faces.len(),
            all_faces.len()
        );
        // Culled output must stay in ascending Manhattan ring order.
        assert!(
            culled_faces
                .windows(2)
                .all(|w| w[0].dx().abs() + w[0].dz().abs() <= w[1].dx().abs() + w[1].dz().abs())
        );
        // Zero false culls: every face whose shifted quad AABB intersects the frustum must be kept.
        let kept: std::collections::HashSet<(i32, i32, u32)> = culled_faces
            .iter()
            .map(|f| (f.dx(), f.dz(), f.face_code))
            .collect();
        for f in &all_faces {
            let verts = f.vertices(input.uv);
            let mut qmin = glam::Vec3::splat(f32::INFINITY);
            let mut qmax = glam::Vec3::splat(f32::NEG_INFINITY);
            for v in verts {
                let p = glam::Vec3::from_array(v.pos) + off;
                qmin = qmin.min(p);
                qmax = qmax.max(p);
            }
            if frustum.intersects(qmin, qmax) {
                assert!(
                    kept.contains(&(f.dx(), f.dz(), f.face_code)),
                    "visible face ({}, {}, {}) was falsely culled",
                    f.dx(),
                    f.dz(),
                    f.face_code
                );
            }
        }
    }

    #[test]
    fn max_faces_upper_bound_covers_worst_case_cloud_disks() {
        // Checkerboard maximizes side faces (every filled cell has all 4 neighbors empty).
        let checker = (
            16u32,
            16u32,
            (0..256).map(|i| ((i / 16) + (i % 16)) % 2 == 0).collect(),
        );
        let solid = (16u32, 16u32, vec![true; 256]);
        for tex in [&checker, &solid] {
            for &range in &[2, 12, 32, 64, 128] {
                for &fast in &[false, true] {
                    for &(cam_y, inside) in &[(100.0, false), (f64::from(CLOUD_HEIGHT) + 2.0, true)]
                    {
                        let input = Input {
                            texture: tex,
                            uv: [0.5, 0.5],
                            camera: glam::DVec3::new(0.0, cam_y, 0.0),
                            time: 0,
                            partial_tick: 0.0,
                            range,
                            fast,
                            color: [1.0; 4],
                            height: CLOUD_HEIGHT,
                        };
                        let actual = reference_gpu_faces(&input, None).len() as u32;
                        let bound = max_faces_upper_bound(radius_cells(range), fast, inside);
                        assert!(
                            actual <= bound,
                            "range={range} fast={fast} inside={inside}: actual {actual} > bound {bound}"
                        );
                    }
                }
            }
        }
    }
}
