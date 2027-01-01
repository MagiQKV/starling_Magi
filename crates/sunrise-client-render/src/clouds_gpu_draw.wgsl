// GPU-procedural instanced cloud vertex shaders appended to `entity.wgsl` and OIT cloud shaders.

@group(1) @binding(2) var<storage, read> gpu_cloud_faces: array<vec2<u32>>;

const CLOUD_GPU_CORNERS = array<u32, 6>(0u, 1u, 2u, 0u, 2u, 3u);
const CLOUD_GPU_SHADE = array<u32, 6>(1u, 0u, 2u, 2u, 3u, 3u);
const CLOUD_GPU_OFFSETS = array<vec3<f32>, 24>(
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

struct CloudGpuExpanded {
    world: vec3<f32>,
    shade: u32,
}

fn expand_cloud_gpu_vertex(vid: u32, iid: u32) -> CloudGpuExpanded {
    let face = gpu_cloud_faces[iid];
    let dx = extractBits(bitcast<i32>(face.x), 0u, 16u);
    let dz = extractBits(bitcast<i32>(face.x), 16u, 16u);
    let code = face.y;
    let is_flat = code >= 12u;
    let is_inside = code >= 6u && code < 12u;
    let dir = select(select(code, code - 6u, is_inside), 0u, is_flat);
    let reversed = is_inside || code == 13u;
    let corner = CLOUD_GPU_CORNERS[vid];
    let c = select(corner, 3u - corner, reversed);
    let local = vec3<f32>(f32(dx) * 12.0, 0.0, f32(dz) * 12.0) + CLOUD_GPU_OFFSETS[dir * 4u + c];
    return CloudGpuExpanded(local + cloud.offset.xyz, select(CLOUD_GPU_SHADE[dir], 0u, is_flat));
}

@vertex fn vs_cloud_gpu_plain(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> CloudOut {
    let v = expand_cloud_gpu_vertex(vid, iid);
    var out: CloudOut;
    out.clip = globals.view_proj * vec4<f32>(v.world, 1.0);
    out.color = cloud.colors[v.shade];
    out.fog_distance = length(v.world);
    return out;
}

@vertex fn vs_cloud_gpu_oit(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> Out {
    let v = expand_cloud_gpu_vertex(vid, iid);
    var out: Out;
    out.clip = globals.view_proj * vec4<f32>(v.world, 1.0);
    out.proj = vec4<f32>(out.clip.xy * 0.5 + out.clip.w * 0.5, out.clip.zw);
    out.uv = cloud.uv.xy;
    let c = cloud.colors[v.shade];
    out.color = c;
    out.back_color = c;
    out.fog_distance = vec2<f32>(length(v.world), 0.0);
    out.overlay_color = vec4<f32>(1.0);
    out.overlay = 4u;
    out.wrap = vec2<f32>(0.0);
    out.light_color = vec4<f32>(1.0);
    out.weather_rect = vec4<f32>(0.0);
    out.glint_uv = vec2<f32>(0.0);
    out.cull = 0u;
    out.tier = 0u;
    return out;
}
