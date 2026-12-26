//! Value types for `ModPipelines` and a frame's pipeline draws: a [`PipelineVertex`], the
//! [`PipelineRun`]s quads are grouped into, a draw's vertex/index source ([`PipelineDrawSource`],
//! [`IndirectSource`]) and the generated [`FanIndices`] buffer for triangle fans.

use super::super::mod_meshes::ResolvedMeshDraw;
use super::super::world_primitives::Upload;
use super::fan_indices_for;
use mod_api::{IndexFormat, PrimitiveTopology};

/// One corner of a pipeline quad, camera-relative.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct PipelineVertex {
    pub pos: [f32; 3],
    pub uv: [f32; 2],
    /// Red in the low byte, then green, blue and alpha, as vanilla encodes them.
    pub color: u32,
}

impl PipelineVertex {
    /// Vertex attributes matching `PipelineVertex` (`pos`, `uv`, `color`).
    pub const ATTRIBUTES: [wgpu::VertexAttribute; 3] =
        wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x2,2=>Unorm8x4];

    /// Vertex buffer layout shared by `ModPipelines` and translated shader-pack mod passes.
    pub const fn buffer_layout() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Self>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &Self::ATTRIBUTES,
        }
    }
}

/// Quads that follow each other in a frame's vertices and draw with one pipeline at one stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PipelineRun {
    /// The pipeline's slot in the frame's [`crate::mod_pipelines::Pipelines`].
    pub slot: u32,
    /// The stage it draws at (`STAGE_AFTER_OPAQUE_BLOCKS..=STAGE_CUSTOM_GEOMETRY`, or OIT stage
    /// `0..=2` for `Batch::oit_runs`).
    pub stage: u32,
    pub quads: u32,
    /// Interned modifier stack id (`0` = no active modifier).
    pub modifier_stack: u32,
}

/// Source of vertex and optional index buffers for one unified [`super::PipelineDraw`].
#[derive(Clone, Debug)]
pub enum PipelineDrawSource {
    /// Transient per-frame byte ranges inside `Batch::transient_vertices` and
    /// `Batch::transient_indices` (used by `draw_vertices` and the `pipeline_quads` shorthand).
    Transient {
        /// `(binding_index, byte_range_in_transient_vertices)`
        vertex_ranges: Vec<(u32, std::ops::Range<u64>)>,
        /// Optional `(index_format, byte_range_in_transient_indices)`
        index_range: Option<(IndexFormat, std::ops::Range<u64>)>,
    },
    /// Zero-copy retained GPU buffers resolved from a [`mod_api::MeshRef`].
    Retained(ResolvedMeshDraw),
    /// Commands read on the GPU from a retained storage buffer ([`mod_api::IndirectDraw`]). The
    /// command's `draw` range is unused.
    Indirect(IndirectSource),
}

/// What an [`mod_api::IndirectDraw`] resolved to: the mesh buffers it binds, and the commands
/// it draws (vanilla `RenderPass.drawIndexedIndirect(commands, drawCount)`).
#[derive(Clone, Debug)]
pub struct IndirectSource {
    /// The buffers of the draw's [`mod_api::MeshRef`]; `None` for a pipeline that pulls its
    /// geometry from a storage buffer. The commands are indexed iff it has an index buffer.
    pub mesh: Option<ResolvedMeshDraw>,
    /// The buffer holding the commands, created with `INDIRECT` usage.
    pub buffer: wgpu::Buffer,
    /// Byte offset of the first command, a multiple of 4 inside `buffer` for all `max_count`.
    pub offset: u64,
    /// How many commands are drawn, or with `count` the most that are.
    pub max_count: u32,
    /// The buffer and byte offset of the GPU-written `u32` count, created with `INDIRECT`
    /// usage (`multi_draw_indirect_count`).
    pub count: Option<(wgpu::Buffer, u64)>,
}

impl IndirectSource {
    /// Check `max_count` commands from `offset` of `buffer` against how they are drawn, before
    /// any GPU call: a non-indexed draw (`mesh` without an index buffer) cannot take a pipeline
    /// of a `Quads`, `Lines` or `TriangleFan` `topology`, which the engine expands from a vertex
    /// range an indirect command does not give it; `buffer` needs `INDIRECT` usage and a
    /// 4-byte `offset`, and must hold `max_count` commands of vanilla's
    /// `INDIRECT_INDEXED_DRAW_SIZE` (indexed) or `INDIRECT_DRAW_SIZE` bytes. A `count` buffer
    /// is refused where `counts` (`RenderCapabilities::multi_draw_indirect_count`) is false,
    /// and needs `INDIRECT` usage and a 4-byte offset with its `u32` inside it.
    pub fn new(
        topology: PrimitiveTopology,
        mesh: Option<ResolvedMeshDraw>,
        buffer: wgpu::Buffer,
        offset: u64,
        max_count: u32,
        count: Option<(wgpu::Buffer, u64)>,
        counts: bool,
    ) -> Result<Self, mod_api::PipelineDrawError> {
        if count.is_some() && !counts {
            return Err(mod_api::PipelineDrawError::UnsupportedIndirectCount);
        }
        if let Some((count, at)) = &count
            && (!count.usage().contains(wgpu::BufferUsages::INDIRECT)
                || !at.is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT)
                || at.checked_add(4).is_none_or(|end| end > count.size()))
        {
            return Err(mod_api::PipelineDrawError::InvalidIndirect);
        }
        let source = Self {
            mesh,
            buffer,
            offset,
            max_count,
            count,
        };
        let stride = if source.index_buffer().is_some() {
            mod_api::INDIRECT_INDEXED_DRAW_SIZE
        } else {
            if matches!(
                topology,
                PrimitiveTopology::Quads
                    | PrimitiveTopology::Lines
                    | PrimitiveTopology::TriangleFan
            ) {
                return Err(mod_api::PipelineDrawError::TopologyMismatch);
            }
            mod_api::INDIRECT_DRAW_SIZE
        };
        if !source.buffer.usage().contains(wgpu::BufferUsages::INDIRECT)
            || !offset.is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT)
            || u64::from(max_count)
                .checked_mul(stride)
                .and_then(|bytes| bytes.checked_add(offset))
                .is_none_or(|end| end > source.buffer.size())
        {
            return Err(mod_api::PipelineDrawError::InvalidIndirect);
        }
        Ok(source)
    }

    /// The index buffer and format that make the commands indexed, if any.
    pub(super) fn index_buffer(&self) -> Option<&(wgpu::Buffer, wgpu::IndexFormat)> {
        self.mesh
            .as_ref()
            .and_then(|mesh| mesh.index_buffer.as_ref())
    }
}

/// Engine-generated index buffer emulating [`PrimitiveTopology::TriangleFan`] as a triangle list.
#[derive(Default)]
pub(crate) struct FanIndices {
    buffer: Option<wgpu::Buffer>,
    vertex_capacity: u32,
}

impl FanIndices {
    /// Ensure the GPU fan index buffer covers at least `vertex_count` vertices using `upload`.
    pub(crate) fn ensure_with_upload(
        &mut self,
        device: &wgpu::Device,
        upload: Upload<'_>,
        vertex_count: u32,
    ) -> &wgpu::Buffer {
        let needed = vertex_count.max(3);
        if self.buffer.is_none() || needed > self.vertex_capacity {
            let capacity = needed.next_power_of_two().max(64);
            let data = fan_indices_for(capacity);
            let bytes: &[u8] = bytemuck::cast_slice(&data);
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Mod pipeline triangle-fan indices"),
                size: bytes.len() as u64,
                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            upload(&buffer, bytes);
            self.buffer = Some(buffer);
            self.vertex_capacity = capacity;
        }
        self.buffer.as_ref().expect("fan index buffer created")
    }

    pub(crate) fn buffer(&self) -> Option<&wgpu::Buffer> {
        self.buffer.as_ref()
    }
}
