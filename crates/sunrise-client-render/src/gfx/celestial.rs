//! The sky's celestial pass (`RenderPipelines.CELESTIAL`): the sun, the moon and the End sky
//! added onto the sky, and on the float frame, in Sunrise's lifted world, the sun's disc in
//! vanilla's colour at the scene's peak (entity.wgsl `fs_sky_sun`).

pub(crate) struct Celestial {
    /// `fs_sky_celestial`, added onto the sky: the End sky, the moon, and the sun wherever the
    /// world isn't lifted.
    pub(super) added: wgpu::RenderPipeline,
    /// `fs_sky_sun` (src + frame × alpha) and `fs_sky_sun_clip` (the min): only on the float
    /// frame, which writes light.
    sun: Option<[wgpu::RenderPipeline; 2]>,
}

impl Celestial {
    pub(super) fn new(
        kept: &super::reuse::On<'_>,
        layout: &wgpu::PipelineLayout,
        shader: &wgpu::ShaderModule,
        vertex: &[Option<wgpu::VertexBufferLayout<'_>>],
        (format, linear): (wgpu::TextureFormat, bool),
    ) -> Self {
        let pipeline = |label, entry, blend, write_mask| {
            kept.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: shader,
                    entry_point: Some("vs_entity"),
                    compilation_options: Default::default(),
                    buffers: vertex,
                },
                primitive: wgpu::PrimitiveState {
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::Always),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: shader,
                    entry_point: Some(entry),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &super::linear_blend::frame_constants(format, linear),
                        ..Default::default()
                    },
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(blend),
                        write_mask,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let component = |src_factor, dst_factor, operation| wgpu::BlendComponent {
            src_factor,
            dst_factor,
            operation,
        };
        use wgpu::{BlendFactor as F, BlendOperation as Op};
        // RenderPipelines.CELESTIAL: additive (src alpha, one), with the colour premultiplied
        // in fs_sky_celestial. Its alpha is how much a texel adds: HDR output (hdr.wgsl) lets
        // the sun's and moon's discs shine; nothing else reads the frame's alpha, so without
        // HDR output the shader adds none and the frame stays opaque.
        let added = pipeline(
            "Celestial bodies",
            "fs_sky_celestial",
            wgpu::BlendState {
                color: component(F::One, F::One, Op::Add),
                alpha: component(F::Zero, F::OneMinusSrcAlpha, Op::Add),
            },
            wgpu::ColorWrites::ALL,
        );
        // The float frame clamps neither the fragment's alpha nor the factor, so the sky's
        // weight may pass 1. The frame's alpha is left alone: nothing reads it here.
        let sun = (format == super::LINEAR_FRAME).then(|| {
            let affine = component(F::One, F::SrcAlpha, Op::Add);
            let min = component(F::One, F::One, Op::Min);
            [
                pipeline(
                    "The sun onto the sky",
                    "fs_sky_sun",
                    wgpu::BlendState {
                        color: affine,
                        alpha: affine,
                    },
                    wgpu::ColorWrites::COLOR,
                ),
                pipeline(
                    "The sun's clip",
                    "fs_sky_sun_clip",
                    wgpu::BlendState {
                        color: min,
                        alpha: min,
                    },
                    wgpu::ColorWrites::COLOR,
                ),
            ]
        });
        Self { added, sun }
    }

    /// Starling: the celestial bodies at the far plane, tested against the depth solid terrain left
    /// (`late_sky`): `added` with the far-plane vertex entry and a depth test. None where the
    /// device refuses it, and the sky keeps its usual order.
    pub(super) fn late(
        kept: &super::reuse::On<'_>,
        layout: &wgpu::PipelineLayout,
        shader: &wgpu::ShaderModule,
        vertex: &[Option<wgpu::VertexBufferLayout<'_>>],
        (format, linear): (wgpu::TextureFormat, bool),
    ) -> Option<wgpu::RenderPipeline> {
        use wgpu::{BlendFactor as F, BlendOperation as Op};
        let component = |src_factor, dst_factor| wgpu::BlendComponent {
            src_factor,
            dst_factor,
            operation: Op::Add,
        };
        kept.try_create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Late celestial bodies"),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some("vs_entity_sky"),
                compilation_options: Default::default(),
                buffers: vertex,
            },
            primitive: wgpu::PrimitiveState {
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some("fs_sky_celestial"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &super::linear_blend::frame_constants(format, linear),
                    ..Default::default()
                },
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState {
                        color: component(F::One, F::One),
                        alpha: component(F::Zero, F::OneMinusSrcAlpha),
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        })
    }

    /// The celestial `quads` (each its place in the buffer and what it is), with `added` bound.
    /// In Sunrise's `lifted` world (HDR lighting on the float frame, no pack, not the title) the
    /// sun's quad takes `fs_sky_sun`'s two passes instead.
    pub(super) fn draw_bodies(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        lifted: bool,
        quads: impl IntoIterator<Item = (u32, super::CelestialBody)>,
    ) {
        for (quad, body) in quads {
            let indices = quad * 6..quad * 6 + 6;
            let sun = self
                .sun
                .as_ref()
                .filter(|_| lifted && body == super::CelestialBody::Sun);
            match sun {
                Some(sun) => {
                    for pipeline in sun {
                        pass.set_pipeline(pipeline);
                        pass.draw_indexed(indices.clone(), 0, 0..1);
                    }
                    pass.set_pipeline(&self.added);
                }
                None => pass.draw_indexed(indices, 0, 0..1),
            }
        }
    }
}

#[cfg(test)]
#[path = "celestial_tests.rs"]
mod tests;
