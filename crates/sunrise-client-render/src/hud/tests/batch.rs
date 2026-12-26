use super::super::*;

#[test]
fn clip_since_keeps_the_visible_part_of_a_straddling_triangle() {
    let mut batch = HudBatch::scratch([320, 240]);
    let start = batch.vertices.len();
    // A right triangle (a quad `a, b, c, c`) whose centre lies outside the rect.
    batch.quad(
        [[0.0, 0.0], [16.0, 0.0], [0.0, 16.0], [0.0, 16.0]],
        [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [0.0, 1.0]],
        u32::MAX,
    );
    batch.clip_since(start, 0.0, 0.0, 16.0, 4.0);
    assert_eq!(batch.vertices.len(), 6);
    assert_eq!(batch.vertices[2].pos, [0.0, 16.0]);
    assert_eq!(
        batch.scissors_in(0..6).collect::<Vec<_>>(),
        [(0..6, Some([0.0, 0.0, 16.0, 4.0])),]
    );
}

#[test]
fn repeated_partial_scissors_leave_gradient_vertex_bytes_unchanged() {
    let atlas = HudAtlas::fonts(&Default::default()).unwrap();
    let mut batch = HudBatch::scratch([4, 2]);
    let mut before = Vec::new();
    for x in 0..4 {
        let start = batch.vertices.len();
        batch.fill_gradient(
            &atlas,
            (x as f32, -0.5, 1.0, 4.0),
            rgba(0, 0, 0, 255),
            rgba(128, 0, 0, 255),
        );
        before.extend_from_slice(&batch.vertices[start..]);
        let top = if x < 2 { 1.0 } else { 0.25 };
        batch.clip_since(start, 0.0, top, 4.0, 2.0);
    }
    batch.clip_since(0, 1.0, 0.0, 4.0, 2.0);

    assert_eq!(
        bytemuck::cast_slice::<_, u8>(&batch.vertices),
        bytemuck::cast_slice::<_, u8>(&before)
    );
    assert_eq!(
        batch.scissors_in(0..24).collect::<Vec<_>>(),
        [
            (0..12, Some([1.0, 1.0, 4.0, 2.0])),
            (12..24, Some([1.0, 0.25, 4.0, 2.0])),
        ]
    );
}

#[test]
fn clip_since_keeps_blend_ranges_in_submission_order() {
    let mut batch = HudBatch::scratch([320, 240]);
    let start = batch.vertices.len();
    let tri = |batch: &mut HudBatch, y: f32| {
        batch.quad(
            [[0.0, y], [8.0, y], [0.0, y + 8.0], [0.0, y + 8.0]],
            [[0.0; 2]; 4],
            u32::MAX,
        );
    };
    tri(&mut batch, 100.0); // outside the hardware scissor
    let foil = batch.vertices.len();
    tri(&mut batch, 0.0); // straddles the bottom edge
    batch.blend_since(foil, Blend::Additive);
    batch.clip_since(start, 0.0, 0.0, 16.0, 4.0);
    assert_eq!(
        batch.runs(),
        [(0..6, Blend::Alpha), (6..12, Blend::Additive)]
    );
    assert_eq!(
        batch.scissors_in(0..12).collect::<Vec<_>>(),
        [(0..12, Some([0.0, 0.0, 16.0, 4.0])),]
    );
}

#[test]
fn clip_since_keeps_the_depth_of_an_item_or_scene_face() {
    let mut batch = HudBatch::scratch([320, 240]);
    let start = batch.vertices.len();
    // Two axis-aligned model faces at different depths, as an item model or a
    // `draw_scene` picture leaves them after `depth_since`.
    let uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    batch.quad_3d(
        [
            [0.0, 0.0, 1.0],
            [8.0, 0.0, 1.0],
            [8.0, 8.0, 1.0],
            [0.0, 8.0, 1.0],
        ],
        uv,
        u32::MAX,
    );
    batch.quad_3d(
        [
            [2.0, 2.0, 3.0],
            [6.0, 2.0, 3.0],
            [6.0, 6.0, 5.0],
            [2.0, 6.0, 5.0],
        ],
        uv,
        u32::MAX,
    );
    batch.depth_since(start, [0.0, 0.0, 320.0, 240.0]);
    let before = batch.vertices.clone();
    assert!(before.iter().any(|v| v.depth > 0.0));
    batch.clip_since(start, 0.0, 0.0, 16.0, 16.0);
    batch.clip_since(start, 0.0, 0.0, 16.0, 4.0);
    assert_eq!(
        batch.scissors_in(0..12).collect::<Vec<_>>(),
        [(0..12, Some([0.0, 0.0, 16.0, 4.0])),]
    );
    assert_eq!(
        bytemuck::cast_slice::<_, u8>(&batch.vertices),
        bytemuck::cast_slice::<_, u8>(&before)
    );
}

#[test]
fn clip_since_restricts_only_the_scoped_part_of_a_coalesced_blend() {
    let mut batch = HudBatch::scratch([320, 240]);
    let quad = |batch: &mut HudBatch, x: f32, y: f32| {
        batch.quad(
            [[x, y], [x + 4.0, y], [x + 4.0, y + 4.0], [x, y + 4.0]],
            [[0.0; 2]; 4],
            u32::MAX,
        );
    };
    quad(&mut batch, 32.0, 32.0);
    batch.invert_since(0);
    let start = batch.vertices.len();
    quad(&mut batch, -8.0, 0.0); // outside
    quad(&mut batch, 0.0, 0.0); // cut at x = 2
    batch.invert_since(start);
    assert_eq!(batch.blends, [(0..18, Blend::Invert)]);

    batch.clip_since(start, 2.0, 0.0, 8.0, 8.0);
    let start = batch.vertices.len();
    quad(&mut batch, 0.0, 0.0);
    batch.invert_since(start);
    batch.clip_since(start, 2.0, 0.0, 2.0, 8.0); // empty scissor
    quad(&mut batch, 16.0, 16.0);
    assert_eq!(
        batch.runs(),
        [(0..24, Blend::Invert), (24..30, Blend::Alpha)]
    );
    assert_eq!(
        batch.scissors_in(0..30).collect::<Vec<_>>(),
        [
            (0..6, None),
            (6..18, Some([2.0, 0.0, 8.0, 8.0])),
            (18..24, Some([2.0, 0.0, 2.0, 8.0])),
            (24..30, None),
        ]
    );
    assert_eq!(batch.vertices[24].pos, [16.0, 16.0]);
}

#[test]
fn draw_scope_rollback_restores_the_prior_batch_tail() {
    let font = crate::font::Font::metrics(&ResourceSource::indexed(Default::default()));
    let mut batch = HudBatch::scratch([320, 240]);
    let corners = [[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]];
    let portal = EndPortalFill {
        game_time: 0.5,
        ..Default::default()
    };
    batch.quad(corners, [[0.0; 2]; 4], u32::MAX);
    batch.invert_since(0);
    batch.clip_since(0, 1.0, 0.0, 3.0, 4.0);
    batch.end_portal = portal;
    batch.glint_alpha = 0.5;
    batch.blur_at = 6;
    let profile = Arc::new(serde_json::json!({"name":"baseline"}));
    batch.inline_profiles.push(profile.clone());
    assert_eq!(
        batch.draw_scope(&font, |batch| {
            batch.quad(corners, [[0.0; 2]; 4], u32::MAX);
            batch.invert_since(6);
            batch.clip_since(6, 1.0, 0.0, 3.0, 4.0);
            batch.quad(corners, [[0.0; 2]; 4], u32::MAX);
            batch.blend_since(12, Blend::Additive);
            batch.end_portal = EndPortalFill::default();
            batch.glint_alpha = 0.25;
            batch.blur_at = 18;
            batch.pictures.push(Arc::new(pictures::Picture {
                id: 1,
                width: 1,
                height: 1,
                pixels: vec![255; 4],
                flags: TextureFlags::default(),
            }));
            batch.patches.push(crate::font::Patch {
                x: 4,
                y: 0,
                width: 1,
                height: 1,
                rgba: vec![255; 4],
            });
            batch
                .inline_profiles
                .push(Arc::new(serde_json::json!({"name":"scoped"})));
            Err::<(), _>("abort")
        }),
        Err("abort")
    );
    batch.quad(corners.map(|[x, y]| [x + 8.0, y]), [[0.0; 2]; 4], u32::MAX);
    assert_eq!(batch.runs(), [(0..6, Blend::Invert), (6..12, Blend::Alpha)]);
    assert_eq!(
        batch.vertices[..6]
            .iter()
            .map(|v| v.pos)
            .collect::<Vec<_>>(),
        [
            [0.0, 0.0],
            [4.0, 0.0],
            [4.0, 4.0],
            [0.0, 0.0],
            [4.0, 4.0],
            [0.0, 4.0]
        ]
    );
    assert_eq!(batch.vertices[6].pos, [8.0, 0.0]);
    assert_eq!(
        batch.scissors_in(0..12).collect::<Vec<_>>(),
        [(0..6, Some([1.0, 0.0, 3.0, 4.0])), (6..12, None),]
    );
    assert_eq!(
        (batch.end_portal, batch.glint_alpha, batch.blur_at),
        (portal, 0.5, 6)
    );
    assert!(batch.pictures.is_empty());
    assert!(batch.patches.is_empty());
    assert_eq!(batch.inline_profiles, [profile]);
}

#[test]
fn an_inline_dynamic_texture_draws_as_its_own_texture_in_the_glyphs_box() {
    let atlas = HudAtlas::fonts(&Default::default()).unwrap();
    let mut span = crate::text::Text::literal("\u{fffc}").spans[0].clone();
    span.style.inline_object = Some(crate::text::InlineObject::Dynamic {
        id: "demo:star".into(),
        handle: 7,
        size: [16, 16],
        fallback: ":star:".into(),
    });
    let mut batch = HudBatch::scratch([320, 240]);
    batch.text_styled(
        &atlas,
        &crate::text::Text::from_spans(vec![span]),
        10.0,
        20.0,
        u32::MAX,
        false,
    );
    let [_, _, w, h] = batch.visible_vertex_bounds(0).unwrap();
    let side = crate::font::INLINE_OBJECT_SIZE;
    assert_eq!((w, h), (side, side), "one glyph box");
    assert_eq!(batch.blends, [(0..6, Blend::Dynamic(7))]);
}

#[test]
fn visible_vertex_bounds_cuts_a_triangle_at_the_physical_scissor_edge() {
    let mut batch = HudBatch::scratch([640, 480]);
    batch.quad(
        [[0.0, 0.0], [16.0, 0.0], [0.0, 16.0], [0.0, 16.0]],
        [[0.0; 2]; 4],
        u32::MAX,
    );
    batch.clip_since(0, 0.0, 4.4, 16.0, 16.0);
    // At scale 2, ceil(4.4 * 2 - 0.5) = 9, so the top edge is y = 9/2.
    // The diagonal x + y = 16 gives max x = 16 - 4.5 = 11.5; max y is 16.
    assert_eq!(batch.visible_vertex_bounds(0), Some([0.0, 4.5, 11.5, 11.5]));
}

#[test]
fn visible_vertex_bounds_omits_a_fully_clipped_run() {
    let mut batch = HudBatch::scratch([320, 240]);
    batch.quad(
        [[0.0, 0.0], [16.0, 0.0], [16.0, 16.0], [0.0, 16.0]],
        [[0.0; 2]; 4],
        u32::MAX,
    );
    batch.clip_since(0, 17.0, 0.0, 32.0, 16.0);
    // The quad ends at x = 16 and the scissor starts at x = 17.
    assert_eq!(batch.visible_vertex_bounds(0), None);
}

#[test]
fn visible_vertex_bounds_combines_runs_with_different_clips() {
    let mut batch = HudBatch::scratch([320, 240]);
    let quad = [[0.0, 0.0], [16.0, 0.0], [16.0, 16.0], [0.0, 16.0]];
    batch.quad(quad, [[0.0; 2]; 4], u32::MAX);
    batch.clip_since(0, 2.0, 4.0, 6.0, 8.0);
    let second = batch.vertices.len();
    batch.quad(quad, [[0.0; 2]; 4], u32::MAX);
    batch.depth_since(second, [0.0, 0.0, 12.0, 12.0]);
    batch.clip_since(second, 10.0, 2.0, 14.0, 10.0);
    // First run: [2, 6] × [4, 8]. Second: [10, 12] × [2, 10], because
    // its depth scissor stops at x = 12. Their union spans x = 2..12, y = 2..10.
    assert_eq!(batch.visible_vertex_bounds(0), Some([2.0, 2.0, 10.0, 8.0]));
}

#[test]
fn visible_vertex_bounds_intersects_nested_clips_within_a_run() {
    let mut batch = HudBatch::scratch([320, 240]);
    let quad = [[0.0, 0.0], [16.0, 0.0], [16.0, 16.0], [0.0, 16.0]];
    batch.quad(quad, [[0.0; 2]; 4], u32::MAX);
    let inner = batch.vertices.len();
    batch.quad(quad.map(|[x, y]| [x + 16.0, y]), [[0.0; 2]; 4], u32::MAX);
    batch.clip_since(inner, 18.0, 2.0, 30.0, 10.0);
    batch.clip_since(0, 4.0, 6.0, 26.0, 14.0);
    // First quad meets just the outer clip: [4, 16] × [6, 14]. The second
    // meets both: [18, 26] × [6, 10], so the bounds of both are [4, 26] × [6, 14].
    assert_eq!(
        batch.visible_vertex_bounds(inner),
        Some([18.0, 6.0, 8.0, 4.0])
    );
    assert_eq!(batch.visible_vertex_bounds(0), Some([4.0, 6.0, 22.0, 8.0]));
}

/// `hud.wgsl`'s `half_bits`, the decoding `fs_tiled` gives a non-negative half (its `exp2` of
/// an integer is the power of two `powi` gives here).
fn half_bits(bits: u32) -> f32 {
    let (exponent, mantissa) = ((bits >> 10) & 0x1F, (bits & 0x3FF) as f32);
    if exponent == 0 {
        return mantissa * 2f32.powi(-24);
    }
    (1.0 + mantissa / 1024.0) * 2f32.powi(exponent as i32 - 15)
}

/// The shader's decoding of a sprite extent's half agrees with `f16`'s own for every
/// non-negative finite half, subnormals included.
#[test]
fn the_tiled_shaders_half_decoding_matches_f16_for_every_extent() {
    for bits in 0..0x7C00u32 {
        assert_eq!(
            half_bits(bits),
            half::f16::from_bits(bits as u16).to_f32(),
            "{bits:#06x}"
        );
    }
}

/// A tiled quad is six vertices whatever its repeats: each carries its corner's place on the
/// repeating grid in `uv`, the sprite's atlas origin in `glint_uv` and its atlas extent as two
/// `f16` in `light` (width low), which `fs_tiled` wraps by; the colour is the vertex colour.
#[test]
fn a_tiled_quad_carries_its_repeats_and_the_sprites_atlas_rect_in_six_vertices() {
    let mut batch = HudBatch::scratch([320, 240]);
    let sprite = Rect {
        u0: 0.25,
        v0: 0.5,
        u1: 0.3125,
        v1: 0.5625,
        w: 16,
        h: 16,
    };
    let repeats = [
        [0.5, 0.25],
        [61_439.5, 0.25],
        [61_439.5, 34_559.5],
        [0.5, 34_559.5],
    ];
    batch.quad_tiled(
        [[0.0, 0.0], [3840.0, 0.0], [3840.0, 2160.0], [0.0, 2160.0]],
        repeats,
        &sprite,
        rgba(1, 2, 3, 4),
    );
    assert_eq!(batch.vertices.len(), 6);
    let corner = [0, 1, 2, 0, 2, 3];
    for (v, i) in batch.vertices.iter().zip(corner) {
        assert_eq!(v.uv, repeats[i]);
        assert_eq!(v.glint_uv, [0.25, 0.5]);
        assert_eq!(v.color, rgba(1, 2, 3, 4));
        let extent = [v.light & 0xFFFF, v.light >> 16]
            .map(|bits| half::f16::from_bits(bits as u16).to_f32());
        assert_eq!(extent, [0.0625, 0.0625]);
        assert_eq!([v.light & 0xFFFF, v.light >> 16].map(half_bits), extent);
    }
}
