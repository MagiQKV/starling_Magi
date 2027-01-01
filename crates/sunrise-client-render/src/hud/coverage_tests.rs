use super::*;
use crate::gfx::hud_coverage;

#[test]
#[ignore = "daily"]
fn repeated_partial_scissors_preserve_the_unclipped_gradient_pixels() {
    let _gpu = crate::gfx::test_gpu::lock();
    let gpu = Gpu::new().expect("HUD scissor test requires the GPU fixture");
    let mut atlas = HudAtlas::build(&ResourceSource::directory(
        "/nonexistent/sunrise-test-assets".into(),
    ))
    .unwrap();
    // The test GPU samples a two-texel atlas: the centre of its first, opaque white texel.
    atlas.white = Rect {
        u0: 0.25,
        u1: 0.25,
        v0: 0.5,
        v1: 0.5,
        w: 1,
        h: 1,
    };
    let draw = |scissor| {
        let mut batch = HudBatch::scratch([4, 2]);
        for x in 0..4 {
            let start = batch.vertices.len();
            batch.fill_gradient(
                &atlas,
                (x as f32, -0.5, 1.0, 4.0),
                rgba(0, 0, 0, 255),
                rgba(128, 0, 0, 255),
            );
            if scissor {
                let top = if x < 2 { 1.0 } else { 0.25 };
                batch.clip_since(start, 0.0, top, 4.0, 2.0);
            }
        }
        if scissor {
            batch.clip_since(0, 1.0, 0.0, 4.0, 2.0);
        }
        gpu.draw(&batch, 0.0, 0.0, false).0
    };
    let whole = draw(false);
    let clipped = draw(true);
    // At the first row's centre (y = 0.5), red is exactly 128 / 4 = 32 in
    // byte units. At the second row's centre (y = 1.5, t = 0.5), red is exactly
    // 128 * 0.5 = 64 in byte units. Neither is a rounding tie. For the scissor
    // comparison use this adapter's own unclipped pixels.
    let (whole, []) = whole.as_chunks::<4>() else {
        panic!("partial texel in unclipped readback");
    };
    let (clipped, []) = clipped.as_chunks::<4>() else {
        panic!("partial texel in clipped readback");
    };
    assert_eq!(whole.len(), 8);
    assert_eq!(clipped.len(), 8);
    assert_eq!(whole[..4], [[32, 0, 0, 255]; 4]);
    assert_eq!(whole[4..], [[64, 0, 0, 255]; 4]);
    for (i, (&pixel, &reference)) in clipped.iter().zip(whole).enumerate() {
        let expected = if matches!(i, 0 | 1 | 4) {
            [0; 4]
        } else {
            reference
        };
        assert_eq!(pixel, expected, "pixel {i}");
    }
}

#[test]
#[ignore = "daily"]
fn standalone_picture_draw_order_and_screen_exit_release() {
    let _gpu = crate::gfx::test_gpu::lock();
    let mut gpu = Gpu::new()
        .expect("standalone_picture_draw_order_and_screen_exit_release requires the GPU fixture");
    let image = Arc::new(pictures::Picture {
        id: u64::MAX,
        width: 1,
        height: 1,
        pixels: vec![255, 0, 0, 255],
        flags: TextureFlags::default(),
    });
    let weak = Arc::downgrade(&image);
    let mut batch = HudBatch::scratch([4, 2]);
    batch.pictures.push(image.clone());
    let rect = Rect {
        u0: 0.0,
        v0: 0.0,
        u1: 1.0,
        v1: 1.0,
        w: 1,
        h: 1,
    };
    batch.rect_uv(0.0, 0.0, 4.0, 2.0, rect, u32::MAX);
    batch.blend_since(0, Blend::Picture(image.id));
    batch.rect_uv(
        2.0,
        0.0,
        2.0,
        2.0,
        Rect {
            u0: 0.0,
            u1: 0.5,
            ..rect
        },
        rgba(0, 255, 0, 255),
    );
    let mut uploads = crate::gfx::upload::Uploads::new(&gpu.device);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    gpu.hud
        .prepare_pictures(&gpu.device, &mut uploads, &mut encoder, &batch);
    uploads.finish(&encoder);
    gpu.queue.submit([encoder.finish()]);
    let (pixels, mask) = gpu.draw(&batch, 0.0, 0.0, true);
    for row in pixels.as_chunks::<16>().0 {
        assert_eq!(&row[..8], &[255, 0, 0, 255, 255, 0, 0, 255]);
        assert_eq!(&row[8..], &[0, 255, 0, 255, 0, 255, 0, 255]);
    }
    assert!(mask.iter().all(|v| *v == 255));
    drop(image);
    drop(batch);
    assert!(weak.upgrade().is_some());
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    gpu.hud.prepare_pictures(
        &gpu.device,
        &mut uploads,
        &mut encoder,
        &HudBatch::scratch([4, 2]),
    );
    assert!(gpu.hud.pictures.is_empty());
    assert!(
        weak.upgrade().is_none(),
        "closing the screen releases pixels and the GPU bind group"
    );
    eprintln!("standalone picture GPU rendering and release exercised");
}

pub(super) struct Gpu {
    pub(super) device: wgpu::Device,
    pub(super) queue: wgpu::Queue,
    pub(super) hud: HudRenderer,
}

impl Gpu {
    pub(super) fn new() -> Option<Self> {
        let adapter = crate::gfx::test_gpu::adapter()?;
        if !hud_coverage::supported(
            adapter.limits().max_color_attachments,
            adapter.get_downlevel_capabilities().flags,
            adapter.get_texture_format_features(hud_coverage::FORMAT),
        ) {
            crate::gfx::test_gpu::skip_or_fail(
                "HUD coverage requires two color attachments, independent blending and R8 rendering",
            );
            return None;
        }
        let (device, queue) =
            crate::gfx::test_gpu::optional_device_with(&adapter, &Default::default())?;
        let atlas = device.create_texture_with_data(
            &queue,
            &wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 2,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &[255, 255, 255, 255, 255, 255, 255, 0],
        );
        let view = atlas.create_view(&Default::default());
        let hud = HudRenderer::new(
            &device,
            hud_coverage::HUD_FORMAT,
            &view,
            &view,
            &view,
            &view,
            &device.create_sampler(&Default::default()),
            true,
            Vec::new(),
        )
        .unwrap();
        Some(Self { device, queue, hud })
    }

    fn texture(&self, format: wgpu::TextureFormat) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 4,
                height: 2,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    }

    /// `batch` drawn on the HUD's target cleared to `backdrop`, with coverage cleared to
    /// `initial`: the target's and the coverage's 8-bit texels.
    pub(super) fn draw(
        &self,
        batch: &HudBatch,
        backdrop: f64,
        initial: f64,
        coverage: bool,
    ) -> (Vec<u8>, Vec<u8>) {
        let frame = self.texture(hud_coverage::HUD_FORMAT);
        let mask = self.texture(hud_coverage::FORMAT);
        let depth = self.texture(wgpu::TextureFormat::Depth32Float);
        let [frame_view, mask_view, depth_view] =
            [&frame, &mask, &depth].map(|t| t.create_view(&Default::default()));
        self.queue
            .write_buffer(&self.hud.buffer, 0, bytemuck::cast_slice(&batch.vertices));
        self.queue.write_buffer(
            &self.hud.uniform,
            0,
            bytemuck::bytes_of(&HudUniform::new([4.0, 2.0, 1.0, 0.75], batch.end_portal)),
        );
        let mut encoder = self.device.create_command_encoder(&Default::default());
        for (view, value) in [(&frame_view, backdrop), (&mask_view, initial)] {
            let mut attachment = hud_coverage::attachment(view);
            attachment.ops.load = wgpu::LoadOp::Clear(wgpu::Color {
                r: value,
                g: value,
                b: value,
                a: value,
            });
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(attachment)],
                ..Default::default()
            });
        }
        self.hud.draw_range(
            &mut encoder,
            &frame_view,
            coverage.then_some(&mask_view),
            &depth_view,
            batch,
            [4, 2],
            0..batch.vertices.len() as u32,
            None,
        );
        let buffers = [&frame, &mask].map(|t| {
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 512,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            encoder.copy_texture_to_buffer(
                t.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(256),
                        rows_per_image: None,
                    },
                },
                t.size(),
            );
            buffer
        });
        self.queue.submit([encoder.finish()]);
        let [color, mask] = buffers.map(|buffer| {
            buffer.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
            buffer.get_mapped_range(..).unwrap().to_vec()
        });
        (
            color
                .chunks(256)
                .flat_map(|r| r[..16].iter().copied())
                .collect(),
            mask.chunks(256)
                .flat_map(|r| r[..4].iter().copied())
                .collect(),
        )
    }

    fn check(&self, batch: &HudBatch, initial: f64, expected: [u8; 4]) {
        let (plain, _) = self.draw(batch, 0.3, initial, false);
        let (color, mask) = self.draw(batch, 0.3, initial, true);
        assert_eq!(color, plain, "coverage changed the primary colour or alpha");
        // The 4 x 2 target's two rows of `expected`: no shorter readback may compare less.
        let want = expected.repeat(2);
        assert_eq!(mask.len(), want.len(), "coverage readback length");
        assert_eq!(mask, want, "coverage bytes");
    }
}

pub(super) fn quad(batch: &mut HudBatch, blend: Blend, color: u32, x: f32, uv: f32) {
    let start = batch.vertices.len();
    batch.quad(
        [[x, 0.0], [x + 2.0, 0.0], [x + 2.0, 2.0], [x, 2.0]],
        [[uv, 0.5]; 4],
        color,
    );
    batch.blend_since(start, blend);
}

#[test]
#[ignore = "daily"]
fn coverage_follows_hud_blends_discard_scissor_and_depth_without_changing_colour() {
    let _gpu = crate::gfx::test_gpu::lock();
    let gpu = Gpu::new().expect("HUD coverage test requires the GPU fixture");
    // Every expected byte is derived from the coverage target alone (R8, cleared to `initial`/255;
    // each draw is stored as 8 bits before the next reads it). `wrap` in gfx/hud_coverage.rs
    // gives each pipeline a coverage `c` and the target blends it as `c + dst * (1 - c)`
    // (One, OneMinusSrc), writing RED only, and nothing for an additive primary blend. Every
    // `initial`, alpha and result below is an integer byte, and each real-number result is an
    // integer number of bytes before any rounding, so no rounding mode can change it.
    for (blend, color, initial, count, expected) in [
        // Alpha (SrcAlpha, OneMinusSrcAlpha): c = a = 51/255 = 1/5, so each draw maps
        // d to 51 + d * 204/255 = 51 + 0.8 d bytes. 30 -> 75 -> 111 over the two quads.
        (Blend::Alpha, rgba(255, 255, 255, 51), 30u8, 2, 111u8),
        // Additive (One, One): the coverage target's write mask is empty, so it keeps its
        // clear value, 77/255, whatever the quad's alpha.
        (Blend::Additive, rgba(255, 255, 255, 51), 77, 1, 77),
        // Invert (OneMinusDst, OneMinusSrc): no scalar reproduces it, so c = 1 whatever the
        // alpha (32/255) or the clear value: 1 + d * 0 = 255 bytes.
        (Blend::Invert, rgba(255, 255, 255, 32), 30, 1, 255),
        // EndPortal (REPLACE, One/Zero): not an alpha blend, c = 1: 255 bytes.
        (Blend::EndPortal, rgba(255, 255, 255, 255), 30, 1, 255),
        // Vignette (Zero, OneMinusSrc): c = max(r, g, b) = 102/255 = 2/5 (the white texel's
        // centre is sampled), so d -> 102 + d * 153/255 = 102 + 0.6 * 30 = 120 bytes.
        (Blend::Vignette, rgba(102, 102, 102, 255), 30, 1, 120),
    ] {
        let backdrop = f64::from(initial) / 255.0;
        let mut batch = HudBatch::new(
            [4, 2],
            crate::hud::GuiScale {
                requested: 1,
                unicode: false,
            },
        );
        for _ in 0..count {
            quad(&mut batch, blend, color, 0.0, 0.25);
        }
        // Crosshair fragments with zero texture alpha discard; EndPortal has no discard.
        if blend == Blend::Invert {
            quad(&mut batch, blend, color, 2.0, 0.75);
        }
        // The quad covers pixels 0 and 1 of each row; pixels 2 and 3 keep the clear value.
        gpu.check(&batch, backdrop, [expected, expected, initial, initial]);
    }
    let mut batch = HudBatch::new(
        [4, 2],
        crate::hud::GuiScale {
            requested: 1,
            unicode: false,
        },
    );
    for depth in [0.25, 0.75] {
        quad(&mut batch, Blend::Alpha, rgba(255, 255, 255, 51), 0.0, 0.25);
        let start = batch.vertices.len() - 6;
        for vertex in &mut batch.vertices[start..] {
            vertex.depth = depth;
        }
    }
    batch.blends.push((0..12, Blend::Depth([1, 0, 2, 2])));
    // Depth tests LessEqual: the 0.25 quad draws and writes depth, the 0.75 one then fails.
    // The scissor x 1..3 leaves pixel 0 alone, pixels 2 and 3 lie outside the quads. One
    // Alpha draw with c = 51/255 over a clear of 30/255: 51 + 0.8 * 30 = 75 bytes (a second
    // blend would give 111).
    gpu.check(&batch, 30.0 / 255.0, [30, 75, 30, 30]);
}

/// The HUD's target is 8-bit as vanilla's frame is, so each draw clips at white before the
/// next blends over it: a text highlight added over a light backdrop, then a 50% black panel.
#[test]
#[ignore = "daily"]
fn each_hud_draw_clips_at_white_as_on_an_8_bit_frame() {
    let _gpu = crate::gfx::test_gpu::lock();
    let gpu = Gpu::new()
        .expect("each_hud_draw_clips_at_white_as_on_an_8_bit_frame requires the GPU fixture");
    let mut batch = HudBatch::scratch([4, 2]);
    quad(
        &mut batch,
        Blend::Additive,
        rgba(128, 128, 128, 255),
        0.0,
        0.25,
    );
    quad(&mut batch, Blend::Alpha, rgba(0, 0, 0, 128), 0.0, 0.25);
    // Vanilla's frame in integers: 204 + 128 clips at 255, then the panel keeps 127/255 of it.
    let (backdrop, highlight, panel) = (204u32, 128u32, 128u32);
    let clipped = (backdrop + highlight).min(255);
    let want = ((clipped * (255 - panel)) as f64 / 255.0).round() as u8;
    assert_eq!(want, 127);
    // The HUD layer's target, and the 8-bit frame a 0.2 pack finishes on in SDR, where the
    // HUD draws without coverage.
    for coverage in [true, false] {
        let (color, mask) = gpu.draw(&batch, f64::from(backdrop) / 255.0, 0.0, coverage);
        // Unclipped, the panel would have kept 127/255 of 332: 165.
        for pixel in [0, 1, 4, 5] {
            assert_eq!(
                color[pixel * 4..pixel * 4 + 3],
                [want; 3],
                "{coverage}: {color:?}"
            );
        }
        // The highlight hides nothing; the panel hides half of what is under it.
        if coverage {
            assert_eq!(mask[0], 128, "{mask:?}");
        }
    }
}

#[test]
#[ignore = "daily"]
fn coverage_preserves_each_cit_blend_and_its_destination_alpha() {
    let _gpu = crate::gfx::test_gpu::lock();
    let mut gpu = Gpu::new().expect(
        "coverage_preserves_each_cit_blend_and_its_destination_alpha requires the GPU fixture",
    );
    use sunrise_optifine::cit::parse_blend;
    // Derivation of the expected bytes. In `fs_cit_glint` each glint RGB is 102/255 and alpha
    // 128/255 (the slot's rgba and the vertex alpha are 1). Over a zero clear, coverage equals
    // 255 * c after saturation, with c from `wrap` in gfx/hud_coverage.rs:
    // - alpha and `770 771 772 773` (SrcAlpha, OneMinusSrcAlpha): c = a, 128.
    // - add, dodge, glint: an additive primary blend, so coverage writes are masked off, 0.
    // - burn (Zero, OneMinusSrcColor): c = max rgb, 102.
    // - multiply (DstColor, OneMinusSrcAlpha): c = a - min rgb, 128 - 102 = 26.
    // - overlay (DstColor, SrcColor): c = 1 - 2 * min rgb, 255 - 204 = 51.
    // - screen, subtract, replace: fully covering, 255.
    // - `0 768` (Zero, SrcColor) and `774 0` (DstColor, Zero): c = 1 - min rgb, 255 - 102 = 153.
    for (name, expected) in [
        ("alpha", 128),
        ("add", 0),
        ("dodge", 0),
        ("glint", 0),
        ("burn", 102),
        ("multiply", 26),
        ("overlay", 51),
        ("screen", 255),
        ("subtract", 255),
        ("replace", 255),
        ("0 768", 153),
        ("774 0", 153),
        ("770 771 772 773", 128),
    ] {
        let textures = cit_glint::GlintTextures {
            width: 1,
            height: 1,
            pixels: vec![102, 102, 102, 128],
            slots: vec![cit_glint::Slot {
                rgba: [1.0; 4],
                blur: false,
                blend: 0,
            }],
            blends: vec![parse_blend(name).unwrap()],
            ..Default::default()
        };
        gpu.hud
            .set_cit_glints(&gpu.device, &gpu.queue, Some(&textures));
        let mut batch = HudBatch::new(
            [4, 2],
            crate::hud::GuiScale {
                requested: 1,
                unicode: false,
            },
        );
        quad(
            &mut batch,
            Blend::CitGlint(0),
            rgba(0, 0, 0, 255),
            0.0,
            0.25,
        );
        quad(
            &mut batch,
            Blend::CitGlint(0),
            rgba(0, 0, 0, 255),
            2.0,
            0.75,
        );
        gpu.check(&batch, 0.0, [expected, expected, 0, 0]);
    }
}

#[test]
#[ignore = "daily"]
fn coverage_uses_pack_texts_final_alpha_and_discard() {
    let _gpu = crate::gfx::test_gpu::lock();
    let mut gpu = Gpu::new()
        .expect("coverage_uses_pack_texts_final_alpha_and_discard requires the GPU fixture");
    // A translated-style struct result and early return; no dependency on game resources.
    let program = crate::core_shader::validated(
        naga::front::wgsl::parse_str("@vertex fn main(@location(0) p: vec2<f32>) -> @builtin(position) vec4<f32> { return vec4(p.x / 2.0 - 1.0, 1.0 - p.y, 0.0, 1.0); }").unwrap(),
        naga::front::wgsl::parse_str("struct Result { @location(0) color: vec4<f32> } @fragment fn main(@builtin(position) p: vec4<f32>) -> Result { if p.x > 2.0 { discard; } return Result(vec4(0.4, 0.2, 0.1, 51.0 / 255.0)); }").unwrap(),
        Vec::new(),
    );
    gpu.hud
        .set_text_shader(&gpu.device, Some((&program, &[])))
        .unwrap();
    assert!(gpu.hud.pack_text.is_some());
    let mut batch = HudBatch::new(
        [4, 2],
        crate::hud::GuiScale {
            requested: 1,
            unicode: false,
        },
    );
    for x in [0.0, 2.0, 0.0, 2.0] {
        quad(&mut batch, Blend::Alpha, rgba(255, 255, 255, 255), x, 0.25);
    }
    for v in &mut batch.vertices {
        v.text = 1;
    }
    // Coverage uses the shader's final alpha, 51/255, not the opaque vertices' alpha.
    // In R8 byte units each draw stores 51 + d * 204/255: 30 -> 75 -> 111, all
    // exact integers. The discarded fragments leave the right half at 30.
    gpu.check(&batch, 30.0 / 255.0, [111, 111, 30, 30]);
}

#[test]
#[ignore = "daily"]
fn a_pack_text_shader_without_a_colour_output_is_dropped_not_wrapped() {
    let _gpu = crate::gfx::test_gpu::lock();
    let mut gpu = Gpu::new().expect("a_pack_text_shader_without_a_colour_output_is_dropped_not_wrapped requires the GPU fixture");
    let program = crate::core_shader::validated(
        naga::front::wgsl::parse_str("@vertex fn main(@location(0) p: vec2<f32>) -> @builtin(position) vec4<f32> { return vec4(p, 0.0, 1.0); }").unwrap(),
        naga::front::wgsl::parse_str("@fragment fn main() -> @location(1) vec4<f32> { return vec4(1.0); }").unwrap(),
        Vec::new(),
    );
    gpu.hud
        .set_text_shader(&gpu.device, Some((&program, &[])))
        .unwrap();
    assert!(gpu.hud.pack_text.is_none());
}

/// A 2 x 1 picture, red then green, nearest and repeating.
fn red_green() -> Arc<pictures::Picture> {
    Arc::new(pictures::Picture {
        id: u64::MAX - 1,
        width: 2,
        height: 1,
        pixels: vec![255, 0, 0, 255, 0, 255, 0, 255],
        flags: TextureFlags::default(),
    })
}

fn prepare(gpu: &mut Gpu, batch: &HudBatch) {
    let mut uploads = crate::gfx::upload::Uploads::new(&gpu.device);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    gpu.hud
        .prepare_pictures(&gpu.device, &mut uploads, &mut encoder, batch);
    uploads.finish(&encoder);
    gpu.queue.submit([encoder.finish()]);
}

#[test]
#[ignore = "daily"]
fn a_repeating_picture_past_u_2_draws_itself_not_a_glint() {
    let _gpu = crate::gfx::test_gpu::lock();
    let mut gpu = Gpu::new()
        .expect("a_repeating_picture_past_u_2_draws_itself_not_a_glint requires the GPU fixture");
    let image = red_green();
    // The harness's frame is 4 x 2 GUI pixels.
    let mut batch = HudBatch::scratch([4, 2]);
    batch.pictures.push(image.clone());
    // `innerBlit` with u from 1 to 3: texel centres at u 1.25, 1.75, 2.25 and 2.75, the last two
    // past the HUD shader's glint marker at u = 2. Repeating, they are red, green, red, green.
    let rect = Rect {
        u0: 1.0,
        v0: 0.0,
        u1: 3.0,
        v1: 1.0,
        w: 2,
        h: 1,
    };
    batch.rect_uv(0.0, 0.0, 4.0, 2.0, rect, u32::MAX);
    batch.blend_since(0, Blend::Picture(image.id));
    prepare(&mut gpu, &batch);
    let (pixels, _) = gpu.draw(&batch, 0.0, 0.0, true);
    let (red, green) = ([255, 0, 0, 255], [0, 255, 0, 255]);
    let drawn: Vec<[u8; 4]> = pixels.as_chunks::<4>().0.to_vec();
    assert_eq!(drawn, [red, green, red, green].repeat(2));
}

#[test]
#[ignore = "daily"]
fn a_held_picture_keeps_its_texture_between_frames_until_released() {
    let _gpu = crate::gfx::test_gpu::lock();
    let mut gpu = Gpu::new().expect(
        "a_held_picture_keeps_its_texture_between_frames_until_released requires the GPU fixture",
    );
    // `held` is the atlas's strong reference to a standalone texture.
    let held = red_green();
    let mut batch = HudBatch::scratch([2, 1]);
    batch.pictures.push(held.clone());
    prepare(&mut gpu, &batch);
    drop(batch);
    // A frame that doesn't draw it (another screen) keeps the uploaded texture.
    prepare(&mut gpu, &HudBatch::scratch([2, 1]));
    assert!(gpu.hud.pictures.contains_key(&held.id));
    // A reload drops the atlas: the next frame releases it.
    let weak = Arc::downgrade(&held);
    drop(held);
    prepare(&mut gpu, &HudBatch::scratch([2, 1]));
    assert!(gpu.hud.pictures.is_empty());
    assert!(weak.upgrade().is_none());
}

/// A translucent annotation crossing an opaque face blends in front without erasing the opaque pixels behind it.
#[test]
#[ignore = "daily"]
fn translucent_annotation_crossing_opaque_face_preserves_opaque_pixels() {
    let _gpu = crate::gfx::test_gpu::lock();
    let gpu = Gpu::new().expect("translucent annotation GPU test requires the GPU fixture");
    let white = [[0.25, 0.5]; 4];
    let mut batch = HudBatch::new(
        [4, 2],
        crate::hud::GuiScale {
            requested: 1,
            unicode: false,
        },
    );
    // Opaque red face at constant depth z = 0.0 covering the entire 4x2 target.
    batch.quad_3d(
        [
            [0.0, 0.0, 0.0],
            [4.0, 0.0, 0.0],
            [4.0, 2.0, 0.0],
            [0.0, 2.0, 0.0],
        ],
        white,
        rgba(255, 0, 0, 255),
    );
    let translucent = batch.vertices.len();
    // Translucent 40% green line slanted from z = +2.0 (left) to z = -6.0 (right): mean z = -2.0 is behind the opaque face, yet pixel 0 sits in front at z = +1.0.
    batch.quad_3d(
        [
            [0.0, 0.0, 2.0],
            [4.0, 0.0, -6.0],
            [4.0, 2.0, -6.0],
            [0.0, 2.0, 2.0],
        ],
        white,
        rgba(0, 255, 0, 102),
    );
    batch.depth_scene_since(0, translucent);
    batch.clip_since(0, 0.0, 0.0, 4.0, 2.0);
    // Pixel 0 blends 40% green over opaque red (153, 102, 0, 255); pixels 1..4 stay pure opaque red behind the face.
    let expected = [
        [153, 102, 0, 255],
        [255, 0, 0, 255],
        [255, 0, 0, 255],
        [255, 0, 0, 255],
    ]
    .repeat(2);
    for coverage in [false, true] {
        let (pixels, _) = gpu.draw(&batch, 0.0, 0.0, coverage);
        let drawn: Vec<[u8; 4]> = pixels.as_chunks::<4>().0.to_vec();
        assert_eq!(drawn, expected, "coverage={coverage}");
    }
}

/// Depth-tested and always-on-top scene annotations produce identical clipped pixels on a fractional rect.
#[test]
#[ignore = "daily"]
fn scene_depth_and_overlay_annotations_share_fractional_scissor_edges() {
    let _gpu = crate::gfx::test_gpu::lock();
    let gpu = Gpu::new().expect("scene fractional scissor GPU test requires the GPU fixture");
    let white = [[0.25, 0.5]; 4];
    let rect = [0.6, 0.0, 3.4, 2.0];
    let make = |always_on_top: bool| {
        let mut batch = HudBatch::new(
            [4, 2],
            crate::hud::GuiScale {
                requested: 1,
                unicode: false,
            },
        );
        batch.quad_3d(
            [
                [0.0, 0.0, 0.0],
                [4.0, 0.0, 0.0],
                [4.0, 2.0, 0.0],
                [0.0, 2.0, 0.0],
            ],
            white,
            rgba(255, 0, 0, 255),
        );
        if !always_on_top {
            batch.depth_scene_since(0, batch.vertices.len());
        }
        batch.clip_since(0, rect[0], rect[1], rect[2], rect[3]);
        gpu.draw(&batch, 0.0, 0.0, false).0
    };
    let depth_pixels: Vec<[u8; 4]> = make(false).as_chunks::<4>().0.to_vec();
    let overlay_pixels: Vec<[u8; 4]> = make(true).as_chunks::<4>().0.to_vec();
    let expected = [
        [0, 0, 0, 0],
        [255, 0, 0, 255],
        [255, 0, 0, 255],
        [0, 0, 0, 0],
    ]
    .repeat(2);
    assert_eq!(depth_pixels, expected);
    assert_eq!(overlay_pixels, depth_pixels);
}
