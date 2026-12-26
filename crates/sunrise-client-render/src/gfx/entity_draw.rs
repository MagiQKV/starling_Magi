use super::*;
#[path = "entity_draw/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;

/// entity.wgsl after the OverlayTexture constants and the particle overlay marker it reads.
pub(super) fn entity_shader() -> String {
    crate::overlay::wgsl_constants()
        + &format!(
            "const EXPLICIT_PARTICLE_OVERLAY: u32 = {EXPLICIT_PARTICLE_OVERLAY}u;\n\
             const ARMOR_GLINT_ONLY_OVERLAY: u32 = {ARMOR_GLINT_ONLY_OVERLAY}u;\n"
        )
        + include_str!("../hdr_light.wgsl")
        + include_str!("../map_tiles.wgsl")
        + include_str!("../entity.wgsl")
}

pub(super) fn entity_binding_entries() -> Vec<wgpu::BindGroupLayoutEntry> {
    let vf = wgpu::ShaderStages::VERTEX_FRAGMENT;
    let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty,
        count: None,
    };
    let mut entries = vec![
        entry(
            0,
            vf,
            wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
        ),
        entry(
            1,
            vf,
            wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
        ),
        entry(
            2,
            vf,
            wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        ),
        entry(
            3,
            vf,
            wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
        ),
        entry(
            4,
            vf,
            wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        ),
        entry(
            5,
            vf,
            wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
        ),
        entry(
            6,
            vf,
            wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        ),
        entry(
            7,
            vf,
            wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
        ),
    ];
    entries.extend(map_pages::layouts());
    entries
}

pub(super) struct EntityTextures {
    pub(super) atlas: wgpu::TextureView,
    pub(super) atlas_sampler: wgpu::Sampler,
    pub(super) lightmap: wgpu::TextureView,
    pub(super) lightmap_sampler: wgpu::Sampler,
    pub(super) glint: wgpu::TextureView,
    pub(super) glint_sampler: wgpu::Sampler,
    pub(super) glint_armor: wgpu::TextureView,
}

impl EntityTextures {
    pub(super) fn group(
        &self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        globals: &wgpu::Buffer,
        maps: &map_pages::MapPages,
    ) -> wgpu::BindGroup {
        let mut entries = vec![
            wgpu::BindGroupEntry {
                binding: 0,
                resource: globals.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&self.atlas),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(&self.atlas_sampler),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(&self.lightmap),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(&self.lightmap_sampler),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::TextureView(&self.glint),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: wgpu::BindingResource::Sampler(&self.glint_sampler),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: wgpu::BindingResource::TextureView(&self.glint_armor),
            },
        ];
        entries.extend(map_pages::bindings(maps.views()));
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Entity resources"),
            layout,
            entries: &entries,
        })
    }
}

pub(super) const ENTITY_ATTRIBUTES: [wgpu::VertexAttribute; 7] = wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x2,2=>Uint32,3=>Unorm8x4,4=>Uint8x4,5=>Snorm8x4,6=>Float32x2];

#[derive(Clone, Copy)]
pub(crate) struct EntityPipelineOptions<'a> {
    pub(super) label: &'a str,
    pub(super) cull_mode: Option<wgpu::Face>,
    pub(super) depth_write: bool,
    pub(super) compare: wgpu::CompareFunction,
    pub(super) bias: wgpu::DepthBiasState,
    pub(super) blend: wgpu::BlendState,
    pub(super) clouds: bool,
    /// `vs_entity` for the entity vertex layout. Clouds still enter at `vs_cloud`.
    pub(super) vertex: &'a str,
    pub(super) fragment: &'a str,
    pub(super) write_mask: wgpu::ColorWrites,
}

/// The additive, depth-tested pipeline for `RenderPipelines.ENERGY_SWIRL` and foil without
/// its armor color pass. Clipped secondary views give the foil the same bias as their entities.
pub(super) fn energy_swirl_options(clipped: bool) -> EntityPipelineOptions<'static> {
    let one_one = wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    };
    EntityPipelineOptions {
        label: if clipped {
            "Foil (clipped world view)"
        } else {
            "Energy swirls"
        },
        cull_mode: None,
        depth_write: false,
        compare: wgpu::CompareFunction::GreaterEqual,
        bias: Default::default(),
        blend: wgpu::BlendState {
            color: one_one,
            alpha: one_one,
        },
        clouds: false,
        vertex: "vs_entity",
        fragment: if clipped {
            "fs_foil_clipped"
        } else {
            "fs_energy_swirl"
        },
        write_mask: wgpu::ColorWrites::ALL,
    }
}

/// Constructs the entity shader pipelines shared by the renderer and its pixel tests.
pub(super) fn entity_pipeline_factory<'a>(
    kept: &'a reuse::On<'a>,
    entity_layout: &'a wgpu::PipelineLayout,
    cloud_layout: &'a wgpu::PipelineLayout,
    entity_shader: &'a wgpu::ShaderModule,
    entity_vertex: &'a [Option<wgpu::VertexBufferLayout<'a>>],
    frame_format: wgpu::TextureFormat,
    linear: bool,
) -> impl Fn(EntityPipelineOptions<'_>) -> wgpu::RenderPipeline + Copy + 'a {
    move |options| {
        let EntityPipelineOptions {
            label,
            cull_mode,
            depth_write,
            compare,
            bias,
            blend,
            clouds,
            vertex,
            fragment,
            write_mask,
        } = options;
        kept.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(if clouds { cloud_layout } else { entity_layout }),
            vertex: wgpu::VertexState {
                module: entity_shader,
                entry_point: Some(if clouds && vertex == "vs_entity" {
                    "vs_cloud"
                } else {
                    vertex
                }),
                compilation_options: Default::default(),
                buffers: entity_vertex,
            },
            primitive: wgpu::PrimitiveState {
                cull_mode,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(depth_write),
                depth_compare: Some(compare),
                stencil: Default::default(),
                bias,
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: entity_shader,
                entry_point: Some(fragment),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &linear_blend::frame_constants(frame_format, linear),
                    ..Default::default()
                },
                targets: &[Some(wgpu::ColorTargetState {
                    format: frame_format,
                    blend: Some(blend),
                    write_mask,
                })],
            }),
            multiview_mask: None,
            cache: None,
        })
    }
}

/// The static block-entity vertex entry point shares entity shading but lives
/// in its own source file and pipeline.
pub(super) fn static_entity_shader() -> String {
    entity_shader() + include_str!("../static_entity.wgsl")
}

impl Renderer {
    pub fn map_page_allocation_failed(&self) -> bool {
        self.map_pages.allocation_failed()
    }

    /// Uploads one generation of prepared geometry. A failed upload leaves the previous
    /// generation in place.
    pub fn install_prepared_models(
        &mut self,
        generation: u64,
        vertices: &[PreparedModelVertex],
        ranges: Vec<Option<(u32, u32)>>,
    ) -> Result<()> {
        if vertices.is_empty() {
            self.prepared_models = None;
            return Ok(());
        }
        let next = PreparedModels::create(
            &self.device,
            &self.reuse,
            &self.entity_bindings,
            prepared_model::prepared_attachment(self.output.frame.format),
            generation,
            vertices,
            ranges,
        )?;
        self.prepared_models = Some(next);
        Ok(())
    }

    /// Move a validated upload out of a candidate renderer until model apply.
    pub fn take_prepared_models(&mut self) -> Option<PreparedModels> {
        self.prepared_models.take()
    }

    /// Publish the already validated model buffer after the atlas is visible.
    pub fn publish_prepared_models(&mut self, models: Option<PreparedModels>) {
        self.prepared_models = models;
    }

    /// The uploaded generation, when a prepared buffer is resident.
    pub fn prepared_generation(&self) -> Option<u64> {
        self.prepared_models
            .as_ref()
            .map(|models| models.generation())
    }

    /// This frame's prepared copies, in entity-stream order. The stored list keeps its capacity.
    pub fn stage_prepared_draws(&mut self, draws: &[PreparedModelDraw]) {
        self.prepared_draws.clear();
        self.prepared_draws.extend_from_slice(draws);
    }

    /// How many of `incoming` copies still fit after `already` are staged.
    pub fn prepared_instance_room(&self, already: u64, incoming: usize) -> usize {
        prepared_model::prepared_instance_room_for(
            already,
            incoming,
            self.device.limits().max_buffer_size,
        )
    }

    /// Device-derived vertex and index byte capacities for the combined entity batch.
    pub fn entity_quad_capacity(&self) -> EntityQuadCapacity {
        EntityQuadCapacity::from_limits(&self.device.limits(), self.entity_skin.is_some())
    }

    /// Whether frame generation is enabled (duplicating first-person hand geometry in the batch).
    pub fn frame_generation_on(&self) -> bool {
        self.frame_gen.on
    }

    pub(super) fn finish_prepared_frame(&mut self) {
        prepared_model::finish_staged(&mut self.prepared_draws);
        self.prepared_cuts.clear();
        self.prepared_ranges.clear();
    }

    /// Bind the hand's vertices on adapters without base-vertex draws.
    pub(super) fn bind_hand_vertices(&self, pass: &mut wgpu::RenderPass<'_>, first: i32) -> i32 {
        if self.base_vertex {
            pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
            first
        } else {
            let offset = first as u64 * std::mem::size_of::<Vertex>() as u64;
            pass.set_vertex_buffer(0, self.entity_buffer.slice(offset..));
            0
        }
    }

    pub(super) fn draw_hand(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        hand: &[Vertex],
        quads: u32,
        first: u32,
    ) {
        pass.set_bind_group(0, &self.hand_group, &[]);
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
        let base_vertex = self.bind_hand_vertices(pass, (first * 4) as i32);
        let hand_kind = |layer: u32| match layer & 0xffff {
            BANNER_PATTERN_OVERLAY => 1u8,
            GLINT_ONLY_OVERLAY => 2u8,
            _ => 0u8,
        };
        let mut at = 0;
        for run in hand.as_chunks::<4>().0[..quads as usize]
            .chunk_by(|a, b| hand_kind(a[0].layer) == hand_kind(b[0].layer))
        {
            let end = at + run.len() as u32;
            pass.set_pipeline(match hand_kind(run[0][0].layer) {
                1 => &self.banner_pattern_pipeline,
                2 => &self.glint_only_pipeline,
                _ => &self.entity_pipeline,
            });
            pass.draw_indexed(at * 6..end * 6, base_vertex, 0..1);
            at = end;
        }
        if light_marks(self.output.frame.format, self.hdr.is_some()) {
            // Drawn into the world: the light sources it holds are marked as the world's are.
            pass.set_pipeline(&self.hdr_entity_mark_pipeline);
            pass.draw_indexed(0..quads * 6, base_vertex, 0..1);
        }
    }
    /// LevelRenderer.submitBlockOutline: the buffer holds `edges` per stroke, the black
    /// secondary stroke first when high contrast is on.
    #[sunrise_mod_api_macros::replaceable]
    pub(super) fn draw_outline(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        edges: u32,
        high_contrast: bool,
    ) {
        pass.set_vertex_buffer(0, self.outline.slice(..));
        // Both strokes are LINES: a pack's rendertype_lines draws them.
        if let Some(lines) = &self.core_lines {
            if high_contrast {
                lines.draw(pass, true, 0..edges);
            }
            let first = if high_contrast { edges } else { 0 };
            lines.draw(pass, false, first..first + edges);
            pass.set_bind_group(0, &self.group, &[]);
            return;
        }
        if high_contrast {
            pass.set_pipeline(&self.lines_secondary);
            pass.draw(0..4, 0..edges);
        }
        pass.set_pipeline(&self.lines);
        let first = if high_contrast { edges } else { 0 };
        pass.draw(0..4, first..first + edges);
    }
}
