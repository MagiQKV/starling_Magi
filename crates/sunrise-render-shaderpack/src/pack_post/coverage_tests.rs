//! `coverage`'s static checks on translated composite programs, and the frame-start swap's
//! choice of buffers (#6858). The programs go through the pack loader, as a pack's would.

use super::*;

const FRAGMENT: &str = "#version 120\nvarying vec2 uv;\n/* DRAWBUFFERS:2 */\n\
                        void main() { gl_FragData[0] = vec4(uv, 0.0, 1.0); }\n";

/// The translated stages of a `composite` program.
fn program(vsh: &str, fsh: &str) -> sunrise_shaders::Program {
    let dir = tempfile::tempdir().unwrap();
    let shaders = dir.path().join("shaders");
    std::fs::create_dir_all(&shaders).unwrap();
    std::fs::write(shaders.join("composite.vsh"), vsh).unwrap();
    std::fs::write(shaders.join("composite.fsh"), fsh).unwrap();
    let pack = sunrise_shaders::Pack::open(dir.path()).unwrap();
    let properties = sunrise_shaders::Properties::parse("", &sunrise_shaders::Macros::default());
    let mut post = sunrise_shaders::load_post(
        &pack,
        "",
        &properties,
        &sunrise_shaders::Macros::standard(),
        &Default::default(),
    );
    let composite = post.programs.remove(0);
    assert_eq!(composite.name, "composite");
    composite
        .program
        .unwrap_or_else(|| panic!("translated: {:?}", post.notes))
}

/// Whether the `composite` vertex stage of `main`'s body is proven to cover its buffers.
fn covers(body: &str) -> bool {
    let vsh = format!(
        "#version 120\nvarying vec2 uv;\nuniform float frameTimeCounter;\n\
         vec4 same(vec4 v) {{ return v; }}\nvoid main() {{\n{body}\n}}\n"
    );
    covers_screen(&program(&vsh, FRAGMENT).vertex)
}

/// The position `main`'s body stores at each corner, when proven to be the only one.
fn positions(body: &str) -> Option<Vec<[f32; 4]>> {
    let vsh = format!(
        "#version 120\nvarying vec2 uv;\nuniform float frameTimeCounter;\n\
         vec4 same(vec4 v) {{ return v; }}\nvoid main() {{\n{body}\n}}\n"
    );
    quad_positions(&program(&vsh, FRAGMENT).vertex)
}

/// The translator's quad corners through GL's quad projection: the viewport's corners, in GL's
/// clip space before the translator's own y flip and z mapping.
#[test]
fn the_quad_runs_through_the_pack_s_position() {
    let viewport = vec![
        [-1.0, -1.0, 0.0, 1.0],
        [1.0, -1.0, 0.0, 1.0],
        [1.0, 1.0, 0.0, 1.0],
        [-1.0, -1.0, 0.0, 1.0],
        [1.0, 1.0, 0.0, 1.0],
        [-1.0, 1.0, 0.0, 1.0],
    ];
    assert_eq!(positions("gl_Position = ftransform();"), Some(viewport));
    // The right half: known, and short of the viewport.
    let half = "gl_Position = ftransform() * vec4(0.5, 1.0, 1.0, 1.0) + vec4(0.5, 0.0, 0.0, 0.0);";
    let xs: Vec<f32> = positions(half).unwrap().iter().map(|p| p[0]).collect();
    assert_eq!(xs, [0.0, 1.0, 1.0, 0.0, 1.0, 0.0]);
    assert!(!covers(half));
    assert_eq!(
        positions("gl_Position = ftransform() + vec4(frameTimeCounter);"),
        None
    );
}

/// The quad has two triangles (0, 1, 2) and (3, 4, 5) splitting the unit square along one
/// diagonal, the corners `covers_screen` maps onto the viewport's.
#[test]
fn the_translator_s_quad_is_the_unit_square_split_on_its_diagonal() {
    let q = sunrise_shaders::COMPOSITE_QUAD;
    assert_eq!(QUAD_VERTICES as usize, q.len());
    assert_eq!((q[0], q[2]), (q[3], q[4]));
    let mut corners = vec![q[0], q[1], q[2], q[5]];
    corners.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(corners, [[0.0, 0.0], [0.0, 1.0], [1.0, 0.0], [1.0, 1.0]]);
}

#[test]
fn the_quad_transforms_packs_use_cover_the_screen() {
    for body in [
        "gl_Position = ftransform(); uv = gl_MultiTexCoord0.xy;",
        "gl_Position = gl_ModelViewProjectionMatrix * gl_Vertex;",
        "gl_Position = gl_ProjectionMatrix * (gl_ModelViewMatrix * gl_Vertex);",
        "gl_Position = vec4(gl_Vertex.xy * 2.0 - 1.0, 0.0, 1.0);",
        "gl_Position = vec4(gl_MultiTexCoord0.xy * 2.0 - 1.0, 0.0, 1.0);",
        // What the position doesn't read may be anything, before or after it.
        "uv = gl_MultiTexCoord0.xy * frameTimeCounter; gl_Position = ftransform();",
        "gl_Position = ftransform(); if (frameTimeCounter > 1.0) uv = vec2(0.5);",
        "gl_Position = ftransform(); for (int i = 0; i < 4; i++) uv += vec2(0.25);",
        // The last store is what `main` leaves.
        "gl_Position = vec4(frameTimeCounter); gl_Position = ftransform();",
    ] {
        assert!(covers(body), "{body}");
    }
}

/// A core-profile `composite` vertex stage of `position`.
fn core_covers(position: &str) -> bool {
    let vsh = format!(
        "#version 330 core\nin vec3 vaPosition;\nuniform mat4 modelViewMatrix;\n\
         uniform mat4 projectionMatrix;\nout vec2 uv;\nvoid main() {{\n\
         gl_Position = {position};\nuv = vaPosition.xy;\n}}\n"
    );
    let fsh = "#version 330 core\nin vec2 uv;\n/* RENDERTARGETS: 2 */\n\
               layout(location = 0) out vec4 color;\nvoid main() { color = vec4(uv, 0.0, 1.0); }\n";
    covers_screen(&program(&vsh, fsh).vertex)
}

#[test]
fn a_core_profile_quad_covers_the_screen() {
    assert!(core_covers("vec4(vaPosition.xy * 2.0 - 1.0, 0.0, 1.0)"));
    // Starling: a full-screen pass that declares these reads its own transform, as Iris gives
    // it (`ScanResult::core_matrix`, scan/starling.rs), not the frame's: the quad then.
    assert!(core_covers(
        "projectionMatrix * modelViewMatrix * vec4(vaPosition, 1.0)"
    ));
}

#[test]
fn a_position_that_isnt_the_viewport_quad_is_not_proven() {
    for body in [
        // Moved by a uniform.
        "gl_Position = ftransform(); gl_Position.x += frameTimeCounter;",
        // Stored in part, or last by something else.
        "gl_Position = ftransform(); gl_Position.x *= 1.0;",
        "gl_Position = ftransform(); gl_Position = vec4(frameTimeCounter);",
        // Under a branch or in a loop.
        "if (frameTimeCounter > 1.0) gl_Position = ftransform();",
        "for (int i = 0; i < 2; i++) gl_Position = ftransform();",
        // After a return that may skip it.
        "if (frameTimeCounter > 1.0) return;\ngl_Position = ftransform();",
        // Through a function, or through a division a GPU needn't round exactly.
        "gl_Position = same(ftransform());",
        "gl_Position = vec4(gl_Vertex.xy * 2.0 - 1.0, 0.0, 1.0) / 1.0;",
        // w of 2: the same square, through the GPU's own division.
        "gl_Position = ftransform() * 2.0;",
        "gl_Position = vec4(gl_Vertex.xy * 2.0 - 1.0, 0.0, 2.0);",
        // A sum that rounds: its bits are the GPU's.
        "gl_Position = vec4(gl_Vertex.xy * 2.0 - 1.0 + 1e-30, 0.0, 1.0);",
        // Beyond GL's far plane.
        "gl_Position = vec4(gl_Vertex.xy * 2.0 - 1.0, 2.0, 1.0);",
        // A full-screen triangle covers the viewport only once clipped: not this shape.
        "vec2 p = gl_VertexID == 1 ? vec2(3.0, -1.0) : gl_VertexID == 2 ? vec2(-1.0, 3.0)\n\
         : vec2(-1.0, -1.0);\ngl_Position = vec4(p, 0.0, 1.0);",
        // The shared corners' x and y the same, their z not: they come from the vertex index.
        "gl_Position = vec4(gl_Vertex.xy * 2.0 - 1.0, gl_VertexID == 3 ? 0.5 : 0.0, 1.0);",
    ] {
        assert!(!covers(body), "{body}");
    }
}

/// The pack's `main` can't rewrite the quad's inputs, or hand the position to a function.
#[test]
fn a_rewritten_input_or_a_position_handed_on_is_not_proven() {
    let vsh = "#version 120\nuniform float frameTimeCounter;\n\
               void shift(inout vec4 p) { p.x += frameTimeCounter; }\n\
               void main() { gl_Position = ftransform(); shift(gl_Position); }\n";
    assert!(!covers_screen(&program(vsh, FRAGMENT).vertex));
    let vsh = "#version 120\nuniform float frameTimeCounter;\n\
               void main() { gl_MultiTexCoord0.x = frameTimeCounter; \
               gl_Position = vec4(gl_MultiTexCoord0.xy * 2.0 - 1.0, 0.0, 1.0); }\n";
    assert!(!covers_screen(&program(vsh, FRAGMENT).vertex));
}

#[test]
fn a_discard_or_a_sample_mask_can_leave_a_pixel_unwritten() {
    let vsh = "#version 120\nvarying vec2 uv;\nvoid main() { gl_Position = ftransform(); uv = gl_MultiTexCoord0.xy; }\n";
    assert!(writes_every_covered_pixel(&program(vsh, FRAGMENT).fragment));
    let discards = "#version 120\nvarying vec2 uv;\n/* DRAWBUFFERS:2 */\n\
                    void main() { if (uv.x < 0.5) discard; gl_FragData[0] = vec4(1.0); }\n";
    assert!(!writes_every_covered_pixel(
        &program(vsh, discards).fragment
    ));
    // Neither GLSL reader makes a sample mask output; WGSL's does.
    let masked = "struct Out { @builtin(sample_mask) mask: u32, @location(0) color: vec4<f32> }\n\
                  @fragment fn main() -> Out { return Out(1u, vec4(1.0)); }\n";
    let module = naga::front::wgsl::parse_str(masked).unwrap();
    assert!(!writes_every_covered_pixel(&module));
}

const fn touch(written: u16, flip: u16, rewrites: u16, sometimes: bool) -> Touch {
    Touch {
        written,
        flip,
        rewrites,
        sometimes,
    }
}

#[test]
fn a_buffer_swaps_when_its_first_writer_replaces_it_whole() {
    // colortex2 (0b100) and colortex3 (0b1000), candidates both.
    let candidates = 0b1100;
    // A full write of colortex2 then a partial one of colortex3.
    let frame = [
        touch(0b100, 0b100, 0b100, false),
        touch(0b1000, 0b1000, 0, false),
    ];
    assert_eq!(swaps(frame, candidates), 0b100);
    // After its full first write, a partial one doesn't matter.
    let frame = [
        touch(0b100, 0b100, 0b100, false),
        touch(0b100, 0b100, 0, false),
    ];
    assert_eq!(swaps(frame, 0b100), 0b100);
    // Written whole without a flip (`flip.composite.colortex2 = false`).
    assert_eq!(swaps([touch(0b100, 0, 0b100, false)], 0b100), 0b100);
    // Never touched: its other side is never seen.
    assert_eq!(swaps([], 0b100), 0b100);
    // Only candidates: colortex4 is replaced whole but isn't one.
    assert_eq!(
        swaps([touch(0b1_0000, 0b1_0000, 0b1_0000, false)], 0b100),
        0b100
    );
}

#[test]
fn a_flip_without_a_write_or_a_partial_first_write_keeps_the_copy() {
    // A forced flip of a buffer the program doesn't write.
    assert_eq!(swaps([touch(0b1000, 0b1100, 0b1000, false)], 0b100), 0);
    // A partial write first, a full one after.
    let frame = [
        touch(0b100, 0b100, 0, false),
        touch(0b100, 0b100, 0b100, false),
    ];
    assert_eq!(swaps(frame, 0b100), 0);
}

#[test]
fn a_program_some_frames_skip_settles_nothing() {
    // A skipped full writer lets the next one decide: full keeps the swap...
    let frame = [
        touch(0b100, 0b100, 0b100, true),
        touch(0b100, 0b100, 0b100, false),
    ];
    assert_eq!(swaps(frame, 0b100), 0b100);
    // ...and partial ends it, as it is the first writer when the other is skipped.
    let frame = [
        touch(0b100, 0b100, 0b100, true),
        touch(0b100, 0b100, 0, false),
    ];
    assert_eq!(swaps(frame, 0b100), 0);
    // A skipped partial writer ends it, whatever follows.
    let frame = [
        touch(0b100, 0b100, 0, true),
        touch(0b100, 0b100, 0b100, false),
    ];
    assert_eq!(swaps(frame, 0b100), 0);
}

/// A module of the translator's shape whose `main` hands the position to a function through a
/// pointer: naga's GLSL reader copies an `inout` argument through a local, so the shape comes
/// from WGSL.
#[test]
fn a_position_handed_to_a_function_by_pointer_is_not_proven() {
    let module = |call: &str| {
        let wgsl = format!(
            "var<private> gl_Position: vec4<f32>;\nvar<private> hz_Vertex: vec4<f32>;\n\
             fn shift(p: ptr<private, vec4<f32>>) {{ (*p).x += 1.0; }}\n\
             fn {main}() {{ gl_Position = vec4(hz_Vertex.xy * 2.0 - 1.0, 0.0, 1.0); {call} }}\n\
             fn {run}() {{ hz_Vertex = vec4(0.0, 0.0, 0.0, 1.0); {main}(); }}\n\
             @vertex fn main() -> @builtin(position) vec4<f32> {{ {run}(); return gl_Position; }}\n",
            main = sunrise_shaders::PACK_MAIN,
            run = sunrise_shaders::VERTEX_RUN,
        );
        naga::front::wgsl::parse_str(&wgsl).unwrap()
    };
    assert!(covers_screen(&module("")));
    assert!(!covers_screen(&module("shift(&gl_Position);")));
}
