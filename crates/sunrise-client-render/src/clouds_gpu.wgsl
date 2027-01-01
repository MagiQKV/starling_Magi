// GPU-procedural cloud emitter: 1-bit occupancy mask to vanilla Manhattan-ring faces and pack quads.

const FLAG_FAST: u32 = 1u;
const FLAG_SHOW_UP: u32 = 2u;
const FLAG_SHOW_DOWN: u32 = 4u;
const FLAG_FRUSTUM_CULL: u32 = 8u;

const CLOUD_FACE_FLAT_DOWN: u32 = 12u;
const CLOUD_FACE_FLAT_UP: u32 = 13u;

struct CloudGpuParams {
    frustum: array<vec4<f32>, 6>,
    // xyz: camera-relative snapped cell offset; w: unused.
    offset: vec4<f32>,
    // xy: white sprite UV for shader-pack vertex expansion; zw: unused.
    uv: vec4<f32>,
    // x: origin_x, y: origin_z, z: texture width, w: texture height.
    dims: vec4<i32>,
    // x: radius, y: total_candidates, z: num_workgroups, w: flags.
    counts: vec4<u32>,
    // x: max_faces capacity; yzw: unused.
    limits: vec4<u32>,
}

@group(0) @binding(0) var<uniform> params: CloudGpuParams;
@group(0) @binding(1) var<storage, read> cloud_mask: array<u32>;
// Per-workgroup face counts (`cloud_count`), overwritten with exclusive offsets (`cloud_scan`) plus total at `[num_workgroups]`.
@group(0) @binding(2) var<storage, read_write> wg_scan_buf: array<u32>;
@group(0) @binding(3) var<storage, read_write> cloud_faces: array<vec2<u32>>;
// Indirect args: [0..4] native DrawIndirect, [4..9] pack DrawIndexedIndirect, [12..15] pack DispatchIndirect.
@group(0) @binding(4) var<storage, read_write> indirect: array<u32>;
// Shader-pack `gbuffers_clouds` expanded 4-vertex quad stream (11 u32 words / vertex).
@group(0) @binding(5) var<storage, read_write> pack_vertices: array<u32>;
// Read-only view of `indirect` for `cloud_expand_pack` so the indirect dispatch never binds it writable.
@group(0) @binding(6) var<storage, read> pack_indirect: array<u32>;

var<workgroup> wg_shared: array<u32, 256>;

fn floor_mod(a: i32, m: i32) -> i32 {
    let r = a % m;
    return select(r, r + m, r < 0);
}

fn cell_bit(ix: i32, iz: i32) -> bool {
    let w = params.dims.z;
    let h = params.dims.w;
    if ix < 0 || ix >= w || iz < 0 || iz >= h {
        return false;
    }
    let bit_idx = u32(iz) * u32(w) + u32(ix);
    return ((cloud_mask[bit_idx >> 5u] >> (bit_idx & 31u)) & 1u) != 0u;
}

// Exact closed-form Manhattan ring bijection (`tid -> (dx, dz)`), matching `clouds::CellIter`.
fn manhattan_cell(tid: u32) -> vec2<i32> {
    if tid == 0u {
        return vec2<i32>(0, 0);
    }
    let two_t = 2u * tid - 1u;
    var r = (1u + u32(sqrt(f32(two_t)))) >> 1u;
    if r == 0u {
        r = 1u;
    }
    loop {
        if 1u + 2u * r * (r + 1u) <= tid {
            r += 1u;
        } else {
            break;
        }
    }
    loop {
        if r > 1u && 1u + 2u * (r - 1u) * r > tid {
            r -= 1u;
        } else {
            break;
        }
    }
    let start = 1u + 2u * (r - 1u) * r;
    let k = tid - start;
    let ri = i32(r);
    if k == 0u {
        return vec2<i32>(-ri, 0);
    }
    if k == 4u * r - 1u {
        return vec2<i32>(ri, 0);
    }
    let km1 = k - 1u;
    let dx = -ri + 1 + i32(km1 >> 1u);
    let z_abs = ri - abs(dx);
    let dz = select(z_abs, -z_abs, (km1 & 1u) == 0u);
    return vec2<i32>(dx, dz);
}

fn cell_in_frustum(dx: i32, dz: i32, is_fast: bool) -> bool {
    let min_p = vec3<f32>(
        f32(dx) * 12.0 + params.offset.x,
        params.offset.y,
        f32(dz) * 12.0 + params.offset.z,
    );
    let max_p = vec3<f32>(
        f32(dx + 1) * 12.0 + params.offset.x,
        params.offset.y + select(4.0, 0.0, is_fast),
        f32(dz + 1) * 12.0 + params.offset.z,
    );
    for (var i = 0u; i < 6u; i++) {
        let p = params.frustum[i];
        let v = select(min_p, max_p, p.xyz >= vec3<f32>(0.0));
        if dot(p.xyz, v) + p.w < 0.0 {
            return false;
        }
    }
    return true;
}

// Returns emitted face bitmask for candidate `tid` (vanilla wraps east/west neighbours by texture height).
fn cell_face_mask(tid: u32, cell: vec2<i32>) -> u32 {
    if tid >= params.counts.y {
        return 0u;
    }
    let r = i32(params.counts.x);
    let dx = cell.x;
    let dz = cell.y;
    if dx * dx + dz * dz > r * r {
        return 0u;
    }
    let flags = params.counts.w;
    let is_fast = (flags & FLAG_FAST) != 0u;
    if (flags & FLAG_FRUSTUM_CULL) != 0u && !cell_in_frustum(dx, dz, is_fast) {
        return 0u;
    }
    let w = params.dims.z;
    let h = params.dims.w;
    let ix = floor_mod(params.dims.x + dx, w);
    let iz = floor_mod(params.dims.y + dz, h);
    if !cell_bit(ix, iz) {
        return 0u;
    }
    if is_fast {
        return (1u << CLOUD_FACE_FLAT_DOWN) | (1u << CLOUD_FACE_FLAT_UP);
    }
    var mask = 0u;
    if (flags & FLAG_SHOW_UP) != 0u {
        mask |= (1u << 1u);
    }
    if (flags & FLAG_SHOW_DOWN) != 0u {
        mask |= 1u;
    }
    if dz > 0 && !cell_bit(ix, floor_mod(iz - 1, h)) {
        mask |= (1u << 2u);
    }
    if dz < 0 && !cell_bit(ix, floor_mod(iz + 1, h)) {
        mask |= (1u << 3u);
    }
    if dx > 0 && !cell_bit(floor_mod(ix - 1, h), iz) {
        mask |= (1u << 4u);
    }
    if dx < 0 && !cell_bit(floor_mod(ix + 1, h), iz) {
        mask |= (1u << 5u);
    }
    if abs(dx) <= 1 && abs(dz) <= 1 {
        mask |= (63u << 6u);
    }
    return mask;
}

fn pack_xz(dx: i32, dz: i32) -> u32 {
    return (bitcast<u32>(dx) & 0xffffu) | ((bitcast<u32>(dz) & 0xffffu) << 16u);
}

// Pass 1: count emitted faces per workgroup.
@compute @workgroup_size(256)
fn cloud_count(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
) {
    let tid = wg.x * 256u + lid.x;
    let cell = manhattan_cell(tid);
    let mask = cell_face_mask(tid, cell);
    wg_shared[lid.x] = countOneBits(mask);
    workgroupBarrier();
    for (var stride = 128u; stride > 0u; stride >>= 1u) {
        if lid.x < stride {
            wg_shared[lid.x] += wg_shared[lid.x + stride];
        }
        workgroupBarrier();
    }
    if lid.x == 0u && wg.x < params.counts.z {
        wg_scan_buf[wg.x] = wg_shared[0u];
    }
}

// Pass 2: single-workgroup chained exclusive prefix sum over all workgroup totals.
@compute @workgroup_size(256)
fn cloud_scan(@builtin(local_invocation_id) lid: vec3<u32>) {
    let lane = lid.x;
    let count = params.counts.z;
    var running_total = 0u;
    var base = 0u;
    while base < count {
        let idx = base + lane;
        var val = 0u;
        if idx < count {
            val = wg_scan_buf[idx];
        }
        wg_shared[lane] = val;
        workgroupBarrier();
        for (var offset = 1u; offset < 256u; offset <<= 1u) {
            var add = 0u;
            if lane >= offset {
                add = wg_shared[lane - offset];
            }
            workgroupBarrier();
            wg_shared[lane] += add;
            workgroupBarrier();
        }
        if idx < count {
            wg_scan_buf[idx] = running_total + wg_shared[lane] - val;
        }
        running_total += wg_shared[255u];
        workgroupBarrier();
        base += 256u;
    }
    if lane == 0u {
        wg_scan_buf[count] = running_total;
        let clamped = min(running_total, params.limits.x);
        // Native DrawIndirectArgs: 6 vertices per quad, `clamped` instances.
        indirect[0u] = 6u;
        indirect[1u] = clamped;
        indirect[2u] = 0u;
        indirect[3u] = 0u;
        // Shader-pack DrawIndexedIndirectArgs: `clamped * 6` quad indices, 1 instance, base_vertex 0.
        indirect[4u] = clamped * 6u;
        indirect[5u] = 1u;
        indirect[6u] = 0u;
        indirect[7u] = 0u;
        indirect[8u] = 0u;
        indirect[9u] = 0u;
        indirect[10u] = 0u;
        indirect[11u] = 0u;
        // DispatchWorkgroupsIndirectArgs for `cloud_expand_pack` (@workgroup_size(64)).
        indirect[12u] = (clamped + 63u) / 64u;
        indirect[13u] = 1u;
        indirect[14u] = 1u;
        indirect[15u] = 0u;
    }
}

// Pass 3: deterministic order-preserving compaction into `cloud_faces`.
@compute @workgroup_size(256)
fn cloud_emit(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
) {
    let lane = lid.x;
    var wg_base = 0u;
    var wg_next = 0u;
    if wg.x < params.counts.z {
        wg_base = wg_scan_buf[wg.x];
        wg_next = wg_scan_buf[wg.x + 1u];
    }
    let wg_has_faces = wg_next > wg_base;

    var cell = vec2<i32>(0, 0);
    var mask = 0u;
    if wg_has_faces {
        let tid = wg.x * 256u + lane;
        cell = manhattan_cell(tid);
        mask = cell_face_mask(tid, cell);
    }
    let count = countOneBits(mask);
    wg_shared[lane] = count;
    workgroupBarrier();
    for (var offset = 1u; offset < 256u; offset <<= 1u) {
        var add = 0u;
        if lane >= offset {
            add = wg_shared[lane - offset];
        }
        workgroupBarrier();
        wg_shared[lane] += add;
        workgroupBarrier();
    }
    if !wg_has_faces || mask == 0u {
        return;
    }
    var out_idx = wg_base + wg_shared[lane] - count;
    let max_faces = params.limits.x;
    let xz = pack_xz(cell.x, cell.y);
    if (params.counts.w & FLAG_FAST) != 0u {
        if out_idx < max_faces {
            cloud_faces[out_idx] = vec2<u32>(xz, CLOUD_FACE_FLAT_DOWN);
        }
        out_idx += 1u;
        if out_idx < max_faces {
            cloud_faces[out_idx] = vec2<u32>(xz, CLOUD_FACE_FLAT_UP);
        }
        return;
    }
    // Exact vanilla emission order: exterior [UP, DOWN, NORTH, SOUTH, WEST, EAST], then interior [DOWN..EAST].
    let ext_order = array<u32, 6>(1u, 0u, 2u, 3u, 4u, 5u);
    for (var i = 0u; i < 6u; i++) {
        let d = ext_order[i];
        if (mask & (1u << d)) != 0u {
            if out_idx < max_faces {
                cloud_faces[out_idx] = vec2<u32>(xz, d);
            }
            out_idx += 1u;
        }
    }
    if (mask >> 6u) != 0u {
        for (var d = 0u; d < 6u; d++) {
            if (mask & (1u << (d + 6u))) != 0u {
                if out_idx < max_faces {
                    cloud_faces[out_idx] = vec2<u32>(xz, 6u + d);
                }
                out_idx += 1u;
            }
        }
    }
}

const PACK_DIR_SHADE = array<u32, 6>(1u, 0u, 2u, 2u, 3u, 3u);
// Packed snorm8x4 normals for directions 0..6 (DOWN, UP, NORTH, SOUTH, WEST, EAST).
const PACK_DIR_NORMAL = array<u32, 6>(
    0x00008100u, // [0, -127, 0, 0]
    0x00007f00u, // [0,  127, 0, 0]
    0x00810000u, // [0, 0, -127, 0]
    0x007f0000u, // [0, 0,  127, 0]
    0x00000081u, // [-127, 0, 0, 0]
    0x0000007fu, // [ 127, 0, 0, 0]
);
const PACK_FACE_OFFSETS = array<vec3<f32>, 24>(
    // 0: DOWN
    vec3<f32>(12.0, 0.0, 0.0), vec3<f32>(12.0, 0.0, 12.0), vec3<f32>(0.0, 0.0, 12.0), vec3<f32>(0.0, 0.0, 0.0),
    // 1: UP
    vec3<f32>(0.0, 4.0, 0.0), vec3<f32>(0.0, 4.0, 12.0), vec3<f32>(12.0, 4.0, 12.0), vec3<f32>(12.0, 4.0, 0.0),
    // 2: NORTH
    vec3<f32>(0.0, 0.0, 0.0), vec3<f32>(0.0, 4.0, 0.0), vec3<f32>(12.0, 4.0, 0.0), vec3<f32>(12.0, 0.0, 0.0),
    // 3: SOUTH
    vec3<f32>(12.0, 0.0, 12.0), vec3<f32>(12.0, 4.0, 12.0), vec3<f32>(0.0, 4.0, 12.0), vec3<f32>(0.0, 0.0, 12.0),
    // 4: WEST
    vec3<f32>(0.0, 0.0, 12.0), vec3<f32>(0.0, 4.0, 12.0), vec3<f32>(0.0, 4.0, 0.0), vec3<f32>(0.0, 0.0, 0.0),
    // 5: EAST
    vec3<f32>(12.0, 0.0, 0.0), vec3<f32>(12.0, 4.0, 0.0), vec3<f32>(12.0, 4.0, 12.0), vec3<f32>(12.0, 0.0, 12.0),
);

// Pass 4 (indirect): expand each 8-byte face into 4 indexed-quad `Vertex` records (44 bytes/vertex).
@compute @workgroup_size(64)
fn cloud_expand_pack(@builtin(global_invocation_id) gid: vec3<u32>) {
    let face_idx = gid.x;
    let face_count = pack_indirect[1u];
    if face_idx >= face_count {
        return;
    }
    let face = cloud_faces[face_idx];
    let dx = extractBits(bitcast<i32>(face.x), 0u, 16u);
    let dz = extractBits(bitcast<i32>(face.x), 16u, 16u);
    let code = face.y;
    let is_flat = code >= CLOUD_FACE_FLAT_DOWN;
    let is_inside = code >= 6u && code < CLOUD_FACE_FLAT_DOWN;
    let dir = select(select(code, code - 6u, is_inside), 0u, is_flat);
    let reversed = is_inside || code == CLOUD_FACE_FLAT_UP;
    let shade = select(PACK_DIR_SHADE[dir], 0u, is_flat);
    let normal = select(
        select(PACK_DIR_NORMAL[dir], PACK_DIR_NORMAL[dir ^ 1u], is_inside),
        0u,
        is_flat,
    );
    let base_pos = vec3<f32>(f32(dx) * 12.0, 0.0, f32(dz) * 12.0);
    let u_bits = bitcast<u32>(params.uv.x);
    let v_bits = bitcast<u32>(params.uv.y);

    for (var vi = 0u; vi < 4u; vi++) {
        let c = select(vi, 3u - vi, reversed);
        let p = base_pos + PACK_FACE_OFFSETS[dir * 4u + c];
        let w = (face_idx * 4u + vi) * 11u;
        pack_vertices[w + 0u] = bitcast<u32>(p.x);
        pack_vertices[w + 1u] = bitcast<u32>(p.y);
        pack_vertices[w + 2u] = bitcast<u32>(p.z);
        pack_vertices[w + 3u] = u_bits;
        pack_vertices[w + 4u] = v_bits;
        pack_vertices[w + 5u] = 4u;          // layer (overlay = cloud)
        pack_vertices[w + 6u] = 0xffffffffu; // color
        pack_vertices[w + 7u] = shade;       // light.x = shade index
        pack_vertices[w + 8u] = normal;      // snorm8x4 normal
        pack_vertices[w + 9u] = 0u;          // glint_uv.x
        pack_vertices[w + 10u] = 0u;         // glint_uv.y
    }
}
