//! One vertex buffer for every terrain section: sections own ranges of it, so
//! a frame binds it once and draws every section with indirect multi-draw.
//! Translucent quads can have an arena of their own (`Arena::translucent`),
//! with pages up to `LARGE_PAGE_BYTES`, and their sorted indices too
//! (`Arena::translucent_indices`): their back-to-front list then stays in one
//! page of each and draws in a few multi-draws.
use std::collections::{BTreeMap, VecDeque};
#[cfg(test)]
#[path = "arena/normal_tests.rs"]
mod normal_tests;
#[cfg(test)]
#[path = "arena/source_tests.rs"]
mod source_tests;
#[path = "arena/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;

/// Ranges are rounded up to this many vertices to limit fragmentation, and
/// start at multiples of it (`flat` names sections by these blocks).
pub const GRAIN: u64 = 256;
/// The largest page of the section arena, and of arenas shaders bind whole
/// as storage, in bytes.
pub const PAGE_BYTES: u64 = 256 << 20;
/// The largest page of an arena no shader binds as storage: under 2 GiB, where
/// DirectX 12 and OpenGL cap buffers (`i32::MAX`), with room for the bytes
/// wgpu-core adds to vertex buffers; the device's own limit still applies.
pub const LARGE_PAGE_BYTES: u64 = (1 << 31) - (1 << 20);

/// Bytes of a slot's source in a page's sidecar (`Page::sources`).
const SOURCE_BYTES: u64 = std::mem::size_of::<crate::mesher::TerrainSource>() as u64;
/// Bytes of a vertex's entry in a page's normal stream (`Page::normals`): its normal, its
/// tangent, and its quad's block id and source word (`terrain_normals::Entry`).
const NORMAL_BYTES: u64 = sunrise_render_shaderpack::pack_atlas::NORMAL_BYTES;

/// Where a range names its quads, for their sources (`Arena::write_sources`): quad `i` by the
/// slot `step * i` of the range. A draw that reads the page finds a quad's source at that slot
/// (`pack_atlas`'s `hz_slot`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuadSlots {
    quads: u64,
    step: u64,
}

impl QuadSlots {
    /// `vertices` as quads of four: each named by its first vertex.
    pub fn vertices(vertices: u64) -> Self {
        Self {
            quads: vertices / 4,
            step: 4,
        }
    }
    /// A compact range of `quads` (`mesher::packed`): each named by its record, which sits at
    /// its place in mesh order.
    pub fn records(quads: u64) -> Self {
        Self { quads, step: 1 }
    }
    /// `sources` by slot of a range of `slots` into `out`: each quad's at the slot naming it,
    /// unknown (zero) between. False, `out` untouched, unless there are quads, one source
    /// per quad, and every quad's slot is in the range.
    pub fn lay_out(
        self,
        sources: &[crate::mesher::TerrainSource],
        slots: u64,
        out: &mut Vec<crate::mesher::TerrainSource>,
    ) -> bool {
        let Some(len) = self.laid_out(sources.len(), slots) else {
            return false;
        };
        out.clear();
        out.resize(len as usize, Default::default());
        for (to, source) in out.iter_mut().step_by(self.step as usize).zip(sources) {
            *to = *source;
        }
        true
    }
}

impl QuadSlots {
    /// The slots `lay_out` fills for `sources` sources in a range of `slots`, or none where it
    /// lays out nothing.
    fn laid_out(self, sources: usize, slots: u64) -> Option<u64> {
        let quads = sources as u64;
        (quads > 0 && quads == self.quads && quads * self.step <= slots)
            .then_some(quads * self.step)
    }
}

/// Free vertex ranges: start -> length, never adjacent.
#[derive(Debug, PartialEq)]
struct FreeList(BTreeMap<u64, u64>);

impl FreeList {
    fn new(capacity: u64) -> Self {
        Self(BTreeMap::from([(0, capacity)]))
    }
    /// First fit.
    fn take(&mut self, len: u64) -> Option<u64> {
        let (&start, &free) = self.0.iter().find(|(_, l)| **l >= len)?;
        self.0.remove(&start);
        if free > len {
            self.0.insert(start + len, free - len);
        }
        Some(start)
    }
    fn give(&mut self, start: u64, len: u64) {
        let (mut start, mut len) = (start, len);
        if let Some((&prev, &prev_len)) = self.0.range(..start).next_back()
            && prev + prev_len == start
        {
            self.0.remove(&prev);
            start = prev;
            len += prev_len;
        }
        if let Some(next_len) = self.0.remove(&(start + len)) {
            len += next_len;
        }
        self.0.insert(start, len);
    }
    /// `give` for many ranges: one merge of the sorted ranges into the list,
    /// where giving them one by one costs a few tree lookups each.
    fn give_all(&mut self, mut ranges: Vec<(u64, u64)>) {
        if ranges.len() < 64 {
            for (start, len) in ranges {
                self.give(start, len);
            }
            return;
        }
        ranges.sort_unstable();
        let mut free = std::mem::take(&mut self.0).into_iter().peekable();
        let mut given = ranges.into_iter().peekable();
        let mut merged: Vec<(u64, u64)> = Vec::new();
        loop {
            let next = match (free.peek(), given.peek()) {
                (Some(a), Some(b)) if a.0 <= b.0 => free.next(),
                (_, Some(_)) => given.next(),
                (Some(_), None) => free.next(),
                (None, None) => break,
            };
            let (start, len) = next.expect("peeked");
            match merged.last_mut() {
                Some(last) if last.0 + last.1 == start => last.1 += len,
                _ => merged.push((start, len)),
            }
        }
        // Sorted: the tree is built in one pass.
        self.0 = merged.into_iter().collect();
    }
}

/// One vertex buffer of the arena; only the newest page grows.
struct Page {
    buffer: wgpu::Buffer,
    /// Optional shader-pack source records, one per vertex slot: a quad's sits at the slot
    /// that names it (`QuadSlots`), the others are zero.
    sources: Option<wgpu::Buffer>,
    /// The normal stream: each vertex slot's normal, tangent, block id and source word
    /// (`NORMAL_BYTES`), where the arena keeps one (`Arena::normals`); made, grown and dropped
    /// with the page.
    normals: Option<wgpu::Buffer>,
    /// Capacity in vertices.
    capacity: u64,
    free: FreeList,
    /// The buffer went to system memory (`Arena::create`'s fallback): meshes
    /// are never moved into it, and it is the first to empty.
    host: bool,
}

impl Page {
    fn bytes(&self) -> u64 {
        self.buffer.size()
            + self.sources.as_ref().map_or(0, wgpu::Buffer::size)
            + self.normals.as_ref().map_or(0, wgpu::Buffer::size)
    }

    /// Its vertices up to the end of its last range in use (`Arena::binding`).
    fn bound(&self) -> u64 {
        let end = match self.free.0.last_key_value() {
            Some((&start, &len)) if start + len == self.capacity => start,
            _ => self.capacity,
        };
        // A page a draw names holds a range; wgpu refuses an empty slice.
        end.max(GRAIN)
    }

    /// Vertices in the page's free ranges.
    fn free_vertices(&self) -> u64 {
        self.free.0.values().sum()
    }
}

/// A new page's buffers (`Arena::create_page`).
struct PageBuffers {
    buffer: wgpu::Buffer,
    normals: Option<wgpu::Buffer>,
    host: bool,
}

/// An arena with this many bytes in free ranges, at least half of its pages,
/// has a page worth emptying (`Arena::sparsest`).
const COMPACT_MIN_FREE: u64 = 128 << 20;
/// A page of at least this many bytes shrinks (`Arena::oversized`) when a page
/// of its ranges in use halves it or is `PAGE_BYTES` smaller.
const SHRINK_MIN_BYTES: u64 = 64 << 20;

/// Terrain vertices in pages of at most `page_limit` vertices (devices cap
/// buffer sizes): a section's vertices sit in one page.
pub struct Arena {
    pages: Vec<Option<Page>>,
    page_bytes: u64,
    stride: u64,
    page_limit: u64,
    /// Vertices past which a page stops growing and the arena starts another,
    /// below `page_limit` (`page_ceiling`: 64-bit Android).
    growth_limit: Option<u64>,
    /// A video-memory buffer of `initial_capacity` vertices for the next page of
    /// that size: an emptied page kept (`trim`, `clear`) or one made ahead of the
    /// first upload (`prewarm`). Only in arenas of `PAGE_BYTES` pages.
    spare: Option<wgpu::Buffer>,
    keeps_spare: bool,
    initial_capacity: u64,
    usage: wgpu::BufferUsages,
    /// A page being emptied (`Arena::close`): nothing is placed in it.
    closing: Option<u32>,
    /// A page had to go to system memory (logged once).
    spilled: bool,
    /// Draws read its sources (`read_sources`): a `shaders/` pack draws terrain from it, flat or
    /// per section reading its pages.
    sources_read: bool,
    /// Its pages have sidecars: a mesh with sources came while they are read.
    sources_enabled: bool,
    /// `write_sources`'s range of sources by slot, kept between uploads.
    source_slots: Vec<crate::mesher::TerrainSource>,
    /// Every page has a normal stream (`with_normals`): a `shaders/` pack's terrain programs read
    /// it in per-section draws (`pack_atlas::TerrainDraws::Normals`).
    normals: bool,
    /// Tests: GPU-local pages fail as if video memory were full.
    #[cfg(test)]
    video_memory_full: bool,
}

impl Arena {
    /// Vertices; `storage` also lets shaders read them as a storage buffer (a shader pack's
    /// terrain program reads the other corners of a vertex's quad for its normal).
    pub fn new(device: &wgpu::Device, stride: u64, capacity: u64, storage: bool) -> Self {
        let usage = if storage {
            wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::STORAGE
        } else {
            wgpu::BufferUsages::VERTEX
        };
        // Ray tracing's unpack pass reads sections here (`ray_scene`).
        let usage = usage | super::surface_setup::ray_query::arena_input(device);
        Self::with_usage(device, stride, capacity, usage, PAGE_BYTES)
    }
    /// Sorted translucent indices; `storage` when compute passes read them.
    pub fn indices(device: &wgpu::Device, capacity: u64, storage: bool) -> Self {
        let usage = if storage {
            wgpu::BufferUsages::INDEX | wgpu::BufferUsages::STORAGE
        } else {
            wgpu::BufferUsages::INDEX
        };
        Self::with_usage(device, 4, capacity, usage, PAGE_BYTES)
    }
    /// Translucent quads' vertices, which no shader reads as storage: pages
    /// up to `LARGE_PAGE_BYTES`. A page this large has no others to empty into
    /// (`sparsest`): once the view has settled, one far larger than its ranges
    /// in use moves into a new page of their size (`oversized`, `open_page`;
    /// `Renderer::shrink_translucent`).
    pub fn translucent(device: &wgpu::Device, stride: u64, capacity: u64) -> Self {
        let usage = wgpu::BufferUsages::VERTEX;
        Self::with_usage(device, stride, capacity, usage, LARGE_PAGE_BYTES)
    }
    /// Sorted indices of the translucent arena's quads: pages up to
    /// `LARGE_PAGE_BYTES` as its own, so its draws keep to one index page too.
    pub(crate) fn translucent_indices(device: &wgpu::Device, capacity: u64) -> Self {
        let usage = wgpu::BufferUsages::INDEX;
        Self::with_usage(device, 4, capacity, usage, LARGE_PAGE_BYTES)
    }
    /// The sorted-index arena and, when `split`, the translucent arena
    /// (vertices of `stride`) with large pages, which no shader binds;
    /// otherwise translucent quads stay in the section arena. The indices go in
    /// large pages too, unless flat draws (`flat`) bind their pages as storage.
    /// The translucent arena keeps a normal stream where the section arena does
    /// (`normals`, `with_normals`).
    pub(crate) fn translucent_arenas(
        device: &wgpu::Device,
        stride: u64,
        flat: bool,
        split: bool,
        normals: bool,
    ) -> (Self, Option<Self>) {
        let indices = if split && !flat {
            Self::translucent_indices(device, 1 << 16)
        } else {
            Self::indices(device, 1 << 16, flat)
        };
        (
            indices,
            split.then(|| Self::translucent(device, stride, 1 << 18).with_normals(normals)),
        )
    }
    fn with_usage(
        device: &wgpu::Device,
        stride: u64,
        capacity: u64,
        usage: wgpu::BufferUsages,
        page_bytes: u64,
    ) -> Self {
        let page_limit = Self::page_limit(&device.limits(), stride, usage, page_bytes);
        let ceiling = page_ceiling(page_bytes);
        let growth_limit = (ceiling < page_bytes).then(|| {
            ((ceiling / stride) / GRAIN * GRAIN)
                .min(page_limit)
                .max(GRAIN)
        });
        let capacity = capacity
            .next_multiple_of(GRAIN)
            .min(growth_limit.unwrap_or(page_limit).min(page_limit));
        Self {
            pages: Vec::new(),
            page_bytes: 0,
            stride,
            page_limit,
            growth_limit,
            spare: None,
            keeps_spare: page_bytes == PAGE_BYTES,
            initial_capacity: capacity,
            usage,
            closing: None,
            spilled: false,
            sources_read: false,
            sources_enabled: false,
            source_slots: Vec::new(),
            normals: false,
            #[cfg(test)]
            video_memory_full: false,
        }
    }
    /// The arena, with a normal stream beside every page's vertices where `on`
    /// (`pack_atlas::TerrainDraws::Normals`). Before any page is made.
    pub(crate) fn with_normals(mut self, on: bool) -> Self {
        debug_assert!(self.pages.is_empty());
        self.normals = on;
        self
    }
    /// Whether every page has a normal stream (`with_normals`).
    pub(crate) fn has_normals(&self) -> bool {
        self.normals
    }
    /// Vertices of `stride` bytes a page of `usage` holds on a device of `limits`: pages of
    /// `page_bytes`, or less where the device's buffers (or the storage bindings that read them
    /// whole) are smaller.
    pub(super) fn page_limit(
        limits: &wgpu::Limits,
        stride: u64,
        usage: wgpu::BufferUsages,
        page_bytes: u64,
    ) -> u64 {
        let mut bytes = limits.max_buffer_size.min(page_bytes);
        if usage.contains(wgpu::BufferUsages::STORAGE) {
            bytes = bytes.min(limits.max_storage_buffer_binding_size);
        }
        (bytes / stride) / GRAIN * GRAIN
    }
    /// A buffer of `capacity` vertices in video memory or, when that is full,
    /// `spill` allows it and so does the device, in system memory: Vulkan
    /// drivers fail an allocation rather than page like OpenGL ones, and
    /// wgpu's default error handler panics. `None` when neither has room.
    fn create(
        &mut self,
        device: &wgpu::Device,
        capacity: u64,
        spill: bool,
    ) -> Option<(wgpu::Buffer, bool)> {
        if let Some(buffer) = self.take_spare(capacity) {
            return Some((buffer, false));
        }
        let usage = self.usage | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
        self.create_buffer(
            device,
            "Section buffer arena",
            capacity * self.stride,
            usage,
            spill,
        )
    }
    /// `create`'s page buffer and, where the arena keeps one (`normals`), its normal stream:
    /// both or neither, so every page of such an arena has one. In system memory (`host`) when
    /// either went there.
    fn create_page(
        &mut self,
        device: &wgpu::Device,
        capacity: u64,
        spill: bool,
    ) -> Option<PageBuffers> {
        let (buffer, host) = self.create(device, capacity, spill)?;
        if !self.normals {
            return Some(PageBuffers {
                buffer,
                normals: None,
                host,
            });
        }
        let usage = wgpu::BufferUsages::VERTEX
            | wgpu::BufferUsages::COPY_DST
            | wgpu::BufferUsages::COPY_SRC;
        let (normals, normals_host) = self.create_buffer(
            device,
            "Terrain normals",
            capacity * NORMAL_BYTES,
            usage,
            spill,
        )?;
        Some(PageBuffers {
            buffer,
            normals: Some(normals),
            host: host || normals_host,
        })
    }
    /// `create` of `bytes` of `usage`.
    fn create_buffer(
        &mut self,
        device: &wgpu::Device,
        label: &str,
        bytes: u64,
        usage: wgpu::BufferUsages,
        spill: bool,
    ) -> Option<(wgpu::Buffer, bool)> {
        #[cfg(test)]
        let local = (!self.video_memory_full)
            .then(|| create_page(device, label, bytes, usage))
            .flatten();
        #[cfg(not(test))]
        let local = create_page(device, label, bytes, usage);
        let local = local.map(|buffer| (buffer, false));
        local.or_else(|| {
            // Mappable buffers are placed in host-visible memory, which the
            // allocator takes from system memory once video memory is full.
            if !spill
                || !device
                    .features()
                    .contains(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS)
            {
                return None;
            }
            let buffer = create_page(device, label, bytes, usage | wgpu::BufferUsages::MAP_WRITE)?;
            if !std::mem::replace(&mut self.spilled, true) {
                log::warn!(
                    "Sunrise: video memory is full; more terrain is kept in system memory \
                     (lower the render distance if frames slow down)"
                );
            }
            Some((buffer, true))
        })
    }
    /// The rounded length a request of `vertices` occupies.
    pub fn span(vertices: u64) -> u64 {
        vertices.max(1).next_multiple_of(GRAIN)
    }
    /// Bytes of every page's buffer.
    pub fn bytes(&self) -> u64 {
        self.page_bytes
    }
    /// The most vertices a page holds.
    pub fn page_vertices(&self) -> u64 {
        self.page_limit
    }
    /// `page`'s buffer up to the end of its last range in use, as draws bind it:
    /// wgpu clears what a binding covers and nothing wrote yet when the frame is
    /// submitted, most of a page just made or grown.
    pub fn binding(&self, page: u32) -> wgpu::BufferSlice<'_> {
        let p = self.pages[page as usize].as_ref().expect("live arena page");
        p.buffer.slice(..p.bound() * self.stride)
    }

    pub(crate) fn has_page(&self, page: u32) -> bool {
        self.pages.get(page as usize).is_some_and(Option::is_some)
    }
    /// Each live page's buffer, by page.
    pub(crate) fn page_buffers(&self) -> impl Iterator<Item = (u32, &wgpu::Buffer)> {
        let pages = self.pages.iter().enumerate();
        pages.filter_map(|(i, p)| Some((i as u32, &p.as_ref()?.buffer)))
    }
    pub fn buffer(&self, page: u32) -> &wgpu::Buffer {
        &self.pages[page as usize]
            .as_ref()
            .expect("live arena page")
            .buffer
    }

    pub fn sources(&self, page: u32) -> Option<&wgpu::Buffer> {
        self.pages[page as usize].as_ref()?.sources.as_ref()
    }

    /// `page`'s normal stream, where the arena keeps one (`with_normals`).
    pub fn normals(&self, page: u32) -> Option<&wgpu::Buffer> {
        self.pages[page as usize].as_ref()?.normals.as_ref()
    }

    /// `page`'s normal stream up to the end of its last range in use, as `binding` binds its
    /// vertices; `None` where the arena keeps none.
    pub(crate) fn normals_binding(&self, page: u32) -> Option<wgpu::BufferSlice<'_>> {
        let p = self.pages[page as usize].as_ref().expect("live arena page");
        Some(p.normals.as_ref()?.slice(..p.bound() * NORMAL_BYTES))
    }

    fn source_buffer(device: &wgpu::Device, capacity: u64) -> Option<wgpu::Buffer> {
        // Draws that read the page bind it whole (`pack_atlas`'s `hz_sources`).
        if capacity * SOURCE_BYTES > device.limits().max_storage_buffer_binding_size {
            return None;
        }
        try_create(
            device,
            "Terrain quad sources",
            capacity * SOURCE_BYTES,
            wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
        )
    }

    /// Whether draws read its sources (`read_sources`).
    pub(crate) fn sources_read(&self) -> bool {
        self.sources_read
    }

    /// Whether draws read its sources from now on: while they don't, sources are not kept
    /// and its pages have no sidecars. Turning it off gives back their buffers, for a
    /// [`Graveyard`].
    pub fn read_sources(&mut self, on: bool) -> Vec<wgpu::Buffer> {
        self.sources_read = on;
        if on {
            return Vec::new();
        }
        self.sources_enabled = false;
        self.source_slots = Vec::new();
        let mut released = Vec::new();
        for p in self.pages.iter_mut().flatten() {
            if let Some(buffer) = p.sources.take() {
                self.page_bytes -= buffer.size();
                released.push(buffer);
            }
        }
        released
    }

    /// The sources of the range of `slots` at `start` of `page`, one per quad as `names` says
    /// where each quad is named, kept only while draws read them (`read_sources`).
    /// Native meshes allocate no sidecar. Once needed, existing pages also get a zeroed
    /// sidecar so moves can retain sources. Failure leaves geometry intact and attributes
    /// unknown; a later source upload may retry its page. The bytes it uploaded.
    pub(crate) fn write_sources(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        uploads: &mut super::upload::Uploads,
        (page, start, slots): (u32, u64, u64),
        names: QuadSlots,
        sources: &[crate::mesher::TerrainSource],
    ) -> u64 {
        if !self.sources_read {
            return 0;
        }
        if !sources.is_empty() && !self.sources_enabled {
            self.sources_enabled = true;
            for p in self.pages.iter_mut().flatten() {
                p.sources = Self::source_buffer(device, p.capacity);
                self.page_bytes += p.sources.as_ref().map_or(0, wgpu::Buffer::size);
            }
        }
        let p = self.pages[page as usize].as_mut().expect("live arena page");
        if p.sources.is_none() && !sources.is_empty() {
            p.sources = Self::source_buffer(device, p.capacity);
            self.page_bytes += p.sources.as_ref().map_or(0, wgpu::Buffer::size);
        }
        if let Some(buffer) = &p.sources {
            let bytes = slots * SOURCE_BYTES;
            if bytes > 0 {
                // Recycled ranges must never keep another mesh's identity, even for a
                // missing or incomplete sidecar. Zero records have no valid bit.
                encoder.clear_buffer(buffer, start * SOURCE_BYTES, Some(bytes));
                if names.lay_out(sources, slots, &mut self.source_slots) {
                    uploads.buffer(
                        encoder,
                        buffer,
                        start * SOURCE_BYTES,
                        bytemuck::cast_slice(&self.source_slots),
                    );
                    return self.source_bytes(names, sources.len(), slots);
                }
            }
        }
        0
    }
    /// The normal stream of `vertices`, written at `start` of `page` (`terrain_normals::stream`),
    /// where the arena keeps one (`with_normals`): with each quad's source and its id under
    /// `ids` where `sources` has one a quad, as `write_sources` keeps them, else none. The bytes
    /// it wrote.
    pub(crate) fn write_normals(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        uploads: &mut super::upload::Uploads,
        (page, start): (u32, u64),
        vertices: &[crate::mesher::TerrainVertex],
        sources: &[crate::mesher::TerrainSource],
        ids: &[i32],
    ) -> u64 {
        use super::terrain_normals::{CHUNK, Entry, stream};
        if !self.normals || vertices.is_empty() {
            return 0;
        }
        let p = self.pages[page as usize].as_ref().expect("live arena page");
        let buffer = p.normals.as_ref().expect("every page has a normal stream");
        let sources = if sources.len() == vertices.len() / 4 {
            sources
        } else {
            &[]
        };
        // A chunk at a time, on the stack: the arena keeps no buffer of its own for it, nor
        // grows the `Renderer` the game holds inline.
        let mut entries = [Entry::default(); CHUNK];
        let chunks = vertices.chunks(CHUNK);
        for (i, chunk) in chunks.enumerate() {
            let entries = &mut entries[..chunk.len()];
            let quads = sources.get(i * CHUNK / 4..).unwrap_or(&[]);
            stream(chunk, quads, ids, entries);
            let at = start + (i * CHUNK) as u64;
            uploads.buffer(
                encoder,
                buffer,
                at * NORMAL_BYTES,
                bytemuck::cast_slice(entries),
            );
        }
        self.stream_bytes(vertices.len() as u64)
    }
    /// Bytes `write_sources` uploads for `sources` sources of a range of `slots` named as
    /// `names` says: a source a slot it lays out while sources are read, else none.
    pub(crate) fn source_bytes(&self, names: QuadSlots, sources: usize, slots: u64) -> u64 {
        let laid_out = names.laid_out(sources, slots).filter(|_| self.sources_read);
        laid_out.map_or(0, |slots| slots * SOURCE_BYTES)
    }
    /// Bytes `write_normals` uploads for `vertices` vertices: an entry each where the arena
    /// keeps a normal stream (`with_normals`), else none.
    pub(crate) fn stream_bytes(&self, vertices: u64) -> u64 {
        if self.normals {
            vertices * NORMAL_BYTES
        } else {
            0
        }
    }
    /// Bytes a vertex (or index) takes in the arena's pages: its own (`stride`) and, where the arena keeps
    /// a normal stream, its entry there, and where its pages have source sidecars, its slot's
    /// source. What moving or uploading a vertex copies.
    pub fn vertex_bytes(&self) -> u64 {
        let sources = if self.sources_enabled {
            SOURCE_BYTES
        } else {
            0
        };
        self.stride + if self.normals { NORMAL_BYTES } else { 0 } + sources
    }
    /// Vertices in `page`'s ranges in use (as `span` rounds them).
    pub fn used(&self, page: u32) -> u64 {
        let page = self.pages[page as usize].as_ref().expect("live arena page");
        page.capacity - page.free_vertices()
    }
    /// A range of `vertices`: (page, first vertex). Grows the newest page
    /// (copying its contents on the GPU, in `encoder`) or starts a new one
    /// when nothing free is large enough; `None` when no memory is left for
    /// it. Writes to the arena belong in `encoder` too, so that those
    /// recorded before a grow reach the grown page.
    pub fn alloc(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        vertices: u64,
    ) -> Option<(u32, u64)> {
        let len = Self::span(vertices).min(self.page_limit);
        if let Some(found) = self.alloc_existing(len) {
            return Some(found);
        }
        let last = self.pages.len().saturating_sub(1);
        if let Some(page) = self.pages.last().and_then(Option::as_ref)
            && page.capacity < self.ceiling()
            && self.closing != Some(last as u32)
        {
            let current = page.capacity;
            let grown = self.grown(current, len);
            if (grown - current >= len || grown == self.ceiling())
                && self.grow(device, encoder, last, grown)
                && let Some(start) = self.pages[last].as_mut().unwrap().free.take(len)
            {
                return Some((last as u32, start));
            }
        }
        let capacity = if self.pages.is_empty() {
            self.initial_capacity
        } else {
            1 << 20
        }
        .min(self.ceiling())
        .max(len)
        .min(self.page_limit);
        // A page just large enough when memory is short.
        let (made, capacity) = match self.create_page(device, capacity, true) {
            Some(made) => (made, capacity),
            None if capacity > len => (self.create_page(device, len, true)?, len),
            None => return None,
        };
        let PageBuffers {
            buffer,
            normals,
            host,
        } = made;
        let mut free = FreeList::new(capacity);
        let start = free.take(len).expect("a new page fits one section");
        let page = Page {
            buffer,
            sources: self
                .sources_enabled
                .then(|| Self::source_buffer(device, capacity))
                .flatten(),
            normals,
            capacity,
            free,
            host,
        };
        let index = self
            .pages
            .iter()
            .position(Option::is_none)
            .unwrap_or_else(|| {
                self.pages.push(None);
                self.pages.len() - 1
            });
        self.page_bytes += page.bytes();
        self.pages[index] = Some(page);
        Some((index as u32, start))
    }
    /// A range of `vertices` in a page that exists already and is not being
    /// emptied: never grows the arena.
    pub(crate) fn alloc_existing(&mut self, vertices: u64) -> Option<(u32, u64)> {
        let len = Self::span(vertices).min(self.page_limit);
        let closing = self.closing;
        self.pages
            .iter_mut()
            .enumerate()
            .filter(|(i, _)| closing != Some(*i as u32))
            .find_map(|(i, page)| Some((i as u32, page.as_mut()?.free.take(len)?)))
    }
    /// `alloc_existing` for a mesh moved off the closing page: only pages in
    /// video memory, so compaction never pushes terrain into system memory.
    pub(crate) fn alloc_moved(&mut self, vertices: u64) -> Option<(u32, u64)> {
        let len = Self::span(vertices).min(self.page_limit);
        let closing = self.closing;
        self.pages
            .iter_mut()
            .enumerate()
            .filter(|(i, p)| closing != Some(*i as u32) && p.as_ref().is_some_and(|p| !p.host))
            .find_map(|(i, page)| Some((i as u32, page.as_mut()?.free.take(len)?)))
    }
    /// The page to empty when much of the arena is free ranges (video memory
    /// that fragmentation keeps: a page goes back only once all of it is free):
    /// the one with the fewest vertices in use that the other pages' free
    /// ranges can take. `None` when the arena is dense enough or already
    /// emptying a page.
    pub(crate) fn sparsest(&self) -> Option<u32> {
        self.sparsest_from(COMPACT_MIN_FREE)
    }
    /// `sparsest` for an arena with at least `min_free` bytes in free ranges.
    fn sparsest_from(&self, min_free: u64) -> Option<u32> {
        if self.closing.is_some() {
            return None;
        }
        let pages = || {
            self.pages
                .iter()
                .enumerate()
                .filter_map(|(i, p)| Some((i, p.as_ref()?)))
        };
        let free: u64 = pages().map(|(_, p)| p.free_vertices()).sum();
        let capacity: u64 = pages().map(|(_, p)| p.capacity).sum();
        if free * self.vertex_bytes() < min_free || free * 2 < capacity {
            return None;
        }
        // Moves only go to video-memory pages (`alloc_moved`).
        let local_free: u64 = pages()
            .filter(|(_, p)| !p.host)
            .map(|(_, p)| p.free_vertices())
            .sum();
        pages()
            .filter_map(|(i, p)| {
                let used = p.capacity - p.free_vertices();
                let own = if p.host { 0 } else { p.free_vertices() };
                // The room elsewhere, less a quarter for first fit's gaps.
                let elsewhere = (local_free - own) / 4 * 3;
                // A page in system memory is emptied first.
                (used > 0 && used <= elsewhere).then_some((!p.host, used, i as u32))
            })
            .min()
            .map(|(_, _, i)| i)
    }
    /// A page far larger than its ranges in use, and the capacity a page of them
    /// gets (`grown`: twice theirs, or `PAGE_BYTES` more; at least the first
    /// page's): one of `SHRINK_MIN_BYTES` or more (its normal stream counted,
    /// `vertex_bytes`), with ranges in use (an empty
    /// one is `trim`'s), that this halves or makes `PAGE_BYTES` smaller. In
    /// system memory too (`open_page` makes the new one in video memory). None
    /// while a page is closing; the page it leads to is not oversized until its
    /// ranges change.
    pub fn oversized(&self) -> Option<(u32, u64)> {
        if self.closing.is_some() {
            return None;
        }
        let saving = PAGE_BYTES / self.stride;
        self.pages.iter().enumerate().find_map(|(i, p)| {
            let p = p.as_ref()?;
            let used = p.capacity - p.free_vertices();
            let capacity = self
                .grown(used, 0)
                .max(self.initial_capacity)
                .next_multiple_of(GRAIN)
                .min(self.page_limit);
            let smaller = 2 * capacity <= p.capacity || capacity + saving <= p.capacity;
            (p.capacity * self.vertex_bytes() >= SHRINK_MIN_BYTES && used > 0 && smaller)
                .then_some((i as u32, capacity))
        })
    }
    /// A new, empty page of `capacity` vertices in video memory, made the newest
    /// (the one that grows), for what `Renderer::shrink_translucent` moves off an
    /// `oversized` page (`alloc_moved`) and for new ranges meanwhile. False, and
    /// nothing changes, when video memory has no room for it: in system memory it
    /// would slow every frame that draws it.
    pub(crate) fn open_page(&mut self, device: &wgpu::Device, capacity: u64) -> bool {
        let Some(PageBuffers {
            buffer,
            normals,
            host,
        }) = self.create_page(device, capacity, false)
        else {
            return false;
        };
        let free = FreeList::new(capacity);
        let page = Page {
            buffer,
            sources: self
                .sources_enabled
                .then(|| Self::source_buffer(device, capacity))
                .flatten(),
            normals,
            capacity,
            free,
            host,
        };
        self.page_bytes += page.bytes();
        self.pages.push(Some(page));
        true
    }
    /// Stops placing vertices in `page` until `reopen`.
    pub fn close(&mut self, page: u32) {
        self.closing = Some(page);
    }
    pub fn reopen(&mut self) {
        self.closing = None;
    }
    pub fn closing(&self) -> Option<u32> {
        self.closing
    }
    /// Records the copy of `vertices` from one range to another of other pages.
    pub fn copy(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        from: (u32, u64),
        to: (u32, u64),
        vertices: u64,
    ) {
        debug_assert_ne!(from.0, to.0);
        encoder.copy_buffer_to_buffer(
            self.buffer(from.0),
            from.1 * self.stride,
            self.buffer(to.0),
            to.1 * self.stride,
            vertices * self.stride,
        );
        if let (Some(from_normals), Some(to_normals)) = (self.normals(from.0), self.normals(to.0)) {
            encoder.copy_buffer_to_buffer(
                from_normals,
                from.1 * NORMAL_BYTES,
                to_normals,
                to.1 * NORMAL_BYTES,
                vertices * NORMAL_BYTES,
            );
        }
        if let Some(to_sources) = self.sources(to.0) {
            let bytes = vertices * SOURCE_BYTES;
            if bytes > 0 {
                match self.sources(from.0) {
                    Some(from_sources) => encoder.copy_buffer_to_buffer(
                        from_sources,
                        from.1 * SOURCE_BYTES,
                        to_sources,
                        to.1 * SOURCE_BYTES,
                        bytes,
                    ),
                    None => encoder.clear_buffer(to_sources, to.1 * SOURCE_BYTES, Some(bytes)),
                }
            }
        }
    }
    pub fn release(&mut self, page: u32, start: u64, vertices: u64) {
        let len = Self::span(vertices).min(self.page_limit);
        self.pages[page as usize]
            .as_mut()
            .expect("live arena page")
            .free
            .give(start, len);
    }
    /// `release` for many ranges (page, start, vertices) at once.
    pub fn release_all(&mut self, ranges: impl IntoIterator<Item = (u32, u64, u64)>) {
        let mut by_page: Vec<Vec<(u64, u64)>> = Vec::new();
        for (page, start, vertices) in ranges {
            let page = page as usize;
            if by_page.len() <= page {
                by_page.resize_with(page + 1, Vec::new);
            }
            by_page[page].push((start, Self::span(vertices).min(self.page_limit)));
        }
        for (page, ranges) in by_page.into_iter().enumerate() {
            if ranges.is_empty() {
                continue;
            }
            let page = self.pages[page].as_mut().expect("live arena page");
            // Every range of the page given back (a far teleport empties the arena): one
            // free range, without sorting tens of thousands into the list.
            let given: u64 = ranges.iter().map(|r| r.1).sum();
            if page.free_vertices() + given == page.capacity {
                page.free = FreeList::new(page.capacity);
            } else {
                page.free.give_all(ranges);
            }
        }
    }
    /// The capacity the newest page grows to for a range of `len`: double, but
    /// by at most `PAGE_BYTES` past that size, so a large page is never left
    /// half empty (nor held twice during the copy) by hundreds of MiB.
    fn grown(&self, current: u64, len: u64) -> u64 {
        // Bound geometric growth as in the Android fork: copying a larger page
        // temporarily holds both allocations in the 32-bit address space.
        let limit = if cfg!(all(target_os = "android", target_pointer_width = "32")) {
            (8 * 1024 * 1024 / self.stride / GRAIN * GRAIN).max(GRAIN)
        } else {
            PAGE_BYTES / self.stride
        };
        let step = current.min(limit);
        (current + step).max(current + len).min(self.ceiling())
    }
    /// Moves a page into a larger buffer; false (the page unchanged) when
    /// there is no memory for it. A page past `PAGE_BYTES` grows in video
    /// memory only: moving all of it to system memory would slow every frame
    /// that draws it, so a new page takes the range instead (and may spill).
    fn grow(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        page: usize,
        capacity: u64,
    ) -> bool {
        let capacity = capacity.next_multiple_of(GRAIN).min(self.page_limit);
        let spill = capacity * self.stride <= PAGE_BYTES;
        let Some(PageBuffers {
            buffer,
            normals,
            host,
        }) = self.create_page(device, capacity, spill)
        else {
            return false;
        };
        let sources = self
            .sources_enabled
            .then(|| Self::source_buffer(device, capacity))
            .flatten();
        let old = self.pages[page].as_mut().expect("live arena page");
        // Copies recorded for the old buffer run before this one.
        encoder.copy_buffer_to_buffer(&old.buffer, 0, &buffer, 0, old.capacity * self.stride);
        if let (Some(from), Some(to)) = (&old.sources, &sources) {
            encoder.copy_buffer_to_buffer(from, 0, to, 0, from.size());
        }
        if let (Some(from), Some(to)) = (&old.normals, &normals) {
            encoder.copy_buffer_to_buffer(from, 0, to, 0, from.size());
        }
        self.page_bytes -= old.bytes();
        old.sources = sources;
        old.normals = normals;
        let previous = old.capacity;
        old.buffer = buffer;
        old.host = host;
        old.capacity = capacity;
        old.free.give(previous, capacity - previous);
        self.page_bytes += old.bytes();
        true
    }
    /// Reclaim after an upload batch, so replacing a section can reuse its range. Gives back
    /// the buffers of the pages it emptied, for a [`Graveyard`].
    pub fn trim(&mut self) -> Vec<wgpu::Buffer> {
        let mut emptied = Vec::new();
        for page in &mut self.pages {
            if page
                .as_ref()
                .is_some_and(|p| p.free.0.len() == 1 && p.free.0.get(&0) == Some(&p.capacity))
                && let Some(p) = page.take()
            {
                self.page_bytes -= p.bytes();
                emptied.push(p);
            }
        }
        // Starling keeps one emptied page as a spare (`keep_spare`); Sunrise's normal streams go back too.
        let mut released = Vec::new();
        for mut page in emptied {
            released.extend(page.normals.take());
            released.extend(self.keep_spare(page));
        }
        if self.closing.is_some_and(|page| !self.has_page(page)) {
            self.closing = None;
        }
        // Keep live page indices stable; later allocations reuse interior holes.
        while self.pages.last().is_some_and(Option::is_none) {
            self.pages.pop();
        }
        released
    }
    /// Drops every page; gives back their buffers, for a [`Graveyard`].
    pub fn clear(&mut self) -> Vec<wgpu::Buffer> {
        self.closing = None;
        self.page_bytes = 0;
        let pages: Vec<Page> = self.pages.drain(..).flatten().collect();
        let mut released = Vec::new();
        for mut page in pages {
            released.extend(page.normals.take());
            released.extend(self.keep_spare(page));
        }
        released
    }
}

/// The bytes past which pages of `page_bytes` stop growing: 32 MiB on 64-bit
/// Android for `PAGE_BYTES` pages (section vertices and their indices). A
/// phone's driver takes long to make a large buffer, and a page that grows is
/// copied while both buffers are held, so new pages of this size come instead.
/// Translucent quads' large pages keep their size. Adapted from
/// Vasysik/sunrise-android (`Arena::growth_limit`, its commits acfb2bae43 and
/// 8c08d71508), MIT, copyright (c) 2026 Ludovic Marie and the Horizon
/// contributors; see THIRD_PARTY_NOTICES.md.
#[cfg(all(target_os = "android", target_pointer_width = "64"))]
fn page_ceiling(page_bytes: u64) -> u64 {
    if page_bytes == PAGE_BYTES {
        32 << 20
    } else {
        page_bytes
    }
}

/// Frames a released page waits before it is freed: by then the GPU is done with the frames that
/// used it, and the bind groups naming it (flat draws' page tables) are gone, so the freeing
/// thread holds its last reference.
const GRAVE_FRAMES: usize = 4;

/// Buffers of released pages, freed [`GRAVE_FRAMES`] frames later on a thread of their own
/// ([`free_later`]): giving a page of up to 256 MB back to the driver on the render thread took
/// that frame 8-14 ms of CPU (Mesa's lavapipe), when flight or a teleport emptied a page.
pub struct Graveyard<T> {
    graves: VecDeque<Vec<T>>,
}

impl<T> Default for Graveyard<T> {
    fn default() -> Self {
        Self {
            graves: VecDeque::new(),
        }
    }
}

impl<T> Graveyard<T> {
    /// Released this frame.
    pub fn add(&mut self, items: impl IntoIterator<Item = T>) {
        if self.graves.is_empty() {
            self.graves.push_back(Vec::new());
        }
        if let Some(grave) = self.graves.back_mut() {
            grave.extend(items);
        }
    }
    /// A frame went by: what was released `GRAVE_FRAMES` frames ago, to free.
    pub fn advance(&mut self) -> Vec<T> {
        self.graves.push_back(Vec::new());
        if self.graves.len() > GRAVE_FRAMES {
            self.graves.pop_front().unwrap_or_default()
        } else {
            Vec::new()
        }
    }
}

/// Drops `items` on a short-lived thread of its own, as `chunk::free_columns` does for
/// unloaded chunks; should the thread not start, they drop here.
pub(crate) fn free_later<T: Send + 'static>(items: Vec<T>) {
    if items.is_empty() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("Buffer freeing".into())
        .spawn(move || drop(items));
}

/// `create_buffer` with an out-of-memory failure returned instead of raised
/// (raised errors are fatal).
pub(super) fn try_create(
    device: &wgpu::Device,
    label: &str,
    size: u64,
    usage: wgpu::BufferUsages,
) -> Option<wgpu::Buffer> {
    let scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage,
        mapped_at_creation: false,
    });
    // Native error scopes resolve at once.
    pollster::block_on(scope.pop()).is_none().then_some(buffer)
}

/// A buffer that is recreated larger when it must hold more.
pub(super) struct Grown {
    pub(super) buffer: wgpu::Buffer,
    pub(super) bytes: u64,
    label: &'static str,
    usage: wgpu::BufferUsages,
}

impl Grown {
    pub(super) fn new(
        device: &wgpu::Device,
        label: &'static str,
        bytes: u64,
        usage: wgpu::BufferUsages,
    ) -> Option<Self> {
        Some(Self {
            buffer: try_create(device, label, bytes, usage)?,
            bytes,
            label,
            usage,
        })
    }
    /// Room for `bytes`, in a power of two within the device's limits:
    /// `Some(true)` when the buffer was made anew (its contents lost), `None`
    /// past the limits or when the memory for it is missing.
    pub(super) fn reserve(&mut self, device: &wgpu::Device, bytes: u64) -> Option<bool> {
        if bytes <= self.bytes {
            return Some(false);
        }
        let limits = device.limits();
        let mut limit = limits.max_buffer_size;
        if self.usage.contains(wgpu::BufferUsages::STORAGE) {
            limit = limit.min(limits.max_storage_buffer_binding_size);
        }
        if bytes > limit {
            return None;
        }
        let size = bytes.next_power_of_two().min(limit & !3);
        self.buffer = try_create(device, self.label, size, self.usage)?;
        self.bytes = size;
        Some(true)
    }
    /// `reserve`, keeping what the buffer held (`runs`' stamps).
    pub(super) fn reserve_keeping(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        bytes: u64,
    ) -> Option<bool> {
        let (old, old_bytes) = (self.buffer.clone(), self.bytes);
        let made = self.reserve(device, bytes)?;
        if made {
            encoder.copy_buffer_to_buffer(&old, 0, &self.buffer, 0, old_bytes);
        }
        Some(made)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A released page is handed back for freeing `GRAVE_FRAMES` frames later, in order.
    #[test]
    fn graveyard_frees_after_its_frames() {
        let mut graves = Graveyard::default();
        graves.add([1, 2]);
        let mut freed = Vec::new();
        for frame in 0..GRAVE_FRAMES + 2 {
            if frame == 1 {
                graves.add([3]);
            }
            freed.push(graves.advance());
        }
        let mut expected = vec![Vec::new(); GRAVE_FRAMES + 2];
        expected[GRAVE_FRAMES - 1] = vec![1, 2];
        expected[GRAVE_FRAMES] = vec![3];
        assert_eq!(freed, expected);
    }

    fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
        device_with(wgpu::Features::empty())
    }

    /// A device with those of `features` the adapter has.
    fn device_with(features: wgpu::Features) -> Option<(wgpu::Device, wgpu::Queue)> {
        let adapter = crate::gfx::test_gpu::adapter()?;
        eprintln!("arena GPU regression: {}", adapter.get_info().name);
        let required_features = adapter.features() & features;
        crate::gfx::test_gpu::optional_device_with(
            &adapter,
            &wgpu::DeviceDescriptor {
                required_features,
                ..Default::default()
            },
        )
    }

    /// A device with the adapter's own limits, as the renderer opens it: page
    /// caps past the default 256 MiB buffer limit show there.
    fn device_at_limits() -> Option<(wgpu::Device, wgpu::Queue)> {
        let adapter = crate::gfx::test_gpu::adapter()?;
        crate::gfx::test_gpu::optional_device_with(
            &adapter,
            &wgpu::DeviceDescriptor {
                required_limits: adapter.limits(),
                ..Default::default()
            },
        )
    }

    /// `device` and `device_at_limits`: the default limits bind 128 MiB of a storage
    /// buffer, half their 256 MiB buffers, so storage pages shrink to the binding there;
    /// the adapter's own let large pages past 256 MiB.
    fn devices() -> Vec<(wgpu::Device, wgpu::Queue)> {
        let devices = [device(), device_at_limits()];
        devices.into_iter().flatten().collect()
    }

    /// `Arena::alloc`, with the copies of a grow submitted at once.
    fn alloc(
        arena: &mut Arena,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vertices: u64,
    ) -> Option<(u32, u64)> {
        let mut encoder = device.create_command_encoder(&Default::default());
        let range = arena.alloc(device, &mut encoder, vertices);
        queue.submit([encoder.finish()]);
        range
    }

    #[test]
    #[ignore = "daily"]
    fn writes_recorded_before_a_grow_reach_the_grown_page() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut arena = Arena::indices(&device, GRAIN, false);
        let mut uploads = super::super::upload::Uploads::new(&device);
        let mut encoder = device.create_command_encoder(&Default::default());
        let (page, start) = arena.alloc(&device, &mut encoder, GRAIN).unwrap();
        uploads.buffer(
            &mut encoder,
            arena.buffer(page),
            start * 4,
            &7u32.to_le_bytes(),
        );
        // The page is full: the next range grows it, in the same encoder.
        let (grown, next) = arena.alloc(&device, &mut encoder, GRAIN).unwrap();
        assert_eq!(grown, page);
        uploads.buffer(
            &mut encoder,
            arena.buffer(grown),
            next * 4,
            &9u32.to_le_bytes(),
        );
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        assert_eq!(read(&device, &queue, arena.buffer(page), start * 4), 7);
        assert_eq!(read(&device, &queue, arena.buffer(page), next * 4), 9);
    }

    /// Released together, every range of a page leaves it one free range (a far teleport
    /// empties the arena at once), while a page keeping some ranges frees only the others.
    #[test]
    #[ignore = "daily"]
    fn ranges_released_at_once_free_exactly_their_vertices() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut arena = Arena::new(&device, 4, GRAIN, false);
        arena.page_limit = 4 * GRAIN;
        let ranges: Vec<(u32, u64)> = (0..8)
            .map(|_| alloc(&mut arena, &device, &queue, GRAIN).unwrap())
            .collect();
        let (first, second) = (ranges[0].0, ranges[7].0);
        assert_ne!(first, second);
        // All four of the first page, the middle two of the second.
        let released: Vec<(u32, u64, u64)> = ranges
            .iter()
            .enumerate()
            .filter(|&(i, _)| i < 4 || i == 5 || i == 6)
            .map(|(_, &(page, start))| (page, start, GRAIN))
            .collect();
        arena.release_all(released);
        let free = |page: u32| -> Vec<(u64, u64)> {
            let free = &arena.pages[page as usize].as_ref().unwrap().free.0;
            free.iter().map(|(&start, &len)| (start, len)).collect()
        };
        assert_eq!(free(first), vec![(0, 4 * GRAIN)]);
        assert_eq!(free(second), vec![(ranges[5].1, 2 * GRAIN)]);
        // The emptied page takes a whole page's range again, without growing.
        let pages = arena.pages.iter().flatten().count();
        assert_eq!(arena.alloc_existing(4 * GRAIN), Some((first, 0)));
        assert_eq!(arena.pages.iter().flatten().count(), pages);
    }

    #[test]
    #[ignore = "daily"]
    fn a_sparse_page_empties_into_the_others_and_is_reclaimed() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut arena = Arena::new(&device, 4, GRAIN, false);
        arena.page_limit = 4 * GRAIN;
        // Eight ranges fill two pages, each holding its own number.
        let ranges: Vec<(u32, u64)> = (0..8)
            .map(|i| {
                let range = alloc(&mut arena, &device, &queue, GRAIN).unwrap();
                queue.write_buffer(
                    arena.buffer(range.0),
                    range.1 * 4,
                    &(100 + i as u32).to_le_bytes(),
                );
                range
            })
            .collect();
        assert_eq!(arena.pages.iter().flatten().count(), 2);
        let (first, second) = (ranges[0].0, ranges[7].0);
        assert_ne!(first, second);
        // Fragmented: one range live in the first page, two in the second.
        for (i, &(page, start)) in ranges.iter().enumerate() {
            if ![0, 6, 7].contains(&i) {
                arena.release(page, start, GRAIN);
            }
        }
        // Dense enough arenas, and ones without room elsewhere, are left alone.
        assert_eq!(arena.sparsest_from(u64::MAX), None);
        assert_eq!(arena.sparsest_from(0), Some(first));
        arena.close(first);
        assert_eq!(
            arena.sparsest_from(0),
            None,
            "one page is emptied at a time"
        );
        // New ranges avoid the closing page though it has room.
        let (page, extra) = alloc(&mut arena, &device, &queue, GRAIN).unwrap();
        assert_eq!(page, second);
        arena.release(page, extra, GRAIN);
        // Its live range moves, data included, and the page goes back.
        let (page, start) = ranges[0];
        let to = arena.alloc_existing(GRAIN).unwrap();
        assert_eq!(to.0, second);
        let mut encoder = device.create_command_encoder(&Default::default());
        arena.copy(&mut encoder, (page, start), to, GRAIN);
        queue.submit([encoder.finish()]);
        arena.release(page, start, GRAIN);
        assert_eq!(read(&device, &queue, arena.buffer(to.0), to.1 * 4), 100);
        // Emptied but not trimmed yet: it stays closed, so uploads can't refill it.
        assert_eq!(arena.closing(), Some(page));
        let refill = alloc(&mut arena, &device, &queue, GRAIN).unwrap();
        assert_ne!(refill.0, page);
        arena.release(refill.0, refill.1, GRAIN);
        let before = arena.bytes();
        arena.trim();
        assert_eq!(arena.bytes(), before - 4 * GRAIN * 4);
        assert_eq!(arena.closing(), None);
        // The others kept their ranges.
        for i in [6, 7] {
            let (page, start) = ranges[i];
            assert_eq!(
                read(&device, &queue, arena.buffer(page), start * 4),
                100 + i as u32
            );
        }
    }

    /// The renderer's half of that compaction (`move_off_page`) moves what each
    /// section holds in the section arena, data and all. Split, that is its
    /// solid quads alone, and nothing of a section without any, whose (0, 0)
    /// names no range of page 0; else solid and translucent quads together,
    /// `translucent_at` along. GPU culling's records of the sections with solid
    /// quads move with them.
    #[test]
    #[ignore = "daily"]
    fn compaction_moves_what_sections_hold_in_the_section_arena() {
        let _gpu = crate::gfx::test_gpu::lock();
        use super::super::{Part, SectionGpu, gpu_culling, move_off_page};
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let stride = std::mem::size_of::<crate::mesher::TerrainVertex>() as u64;
        let section = |(page, start), translucent_at, solid, translucent| SectionGpu {
            page,
            start,
            translucent_at,
            solid,
            solid_slots: u64::from(solid) * 4,
            packed: false,
            packed_far: false,
            sides: crate::mesher::Sides::unsorted(solid),
            translucent,
            sort: super::super::translucency::SortState::new(Vec::new()),
            sorted_indices: None,
            flat_id: None,
            gpu_id: None,
            gpu_fading: false,
            fading: None,
            leaving: None,
            animated_layers: Box::new([]),
        };
        for split in [true, false] {
            let mut arena = Arena::new(&device, stride, 4 * GRAIN, false);
            arena.page_limit = 4 * GRAIN;
            // Page 0: two sections' grains and two free ones; page 1: one taken.
            let (_, a) = alloc(&mut arena, &device, &queue, GRAIN).unwrap();
            let (_, b) = alloc(&mut arena, &device, &queue, GRAIN).unwrap();
            let (_, rest) = alloc(&mut arena, &device, &queue, 2 * GRAIN).unwrap();
            assert_eq!(alloc(&mut arena, &device, &queue, GRAIN), Some((1, 0)));
            arena.release(0, rest, 2 * GRAIN);
            // Split, a grain of solid quads each (the first's translucent ones, and
            // all of a water section's, in the translucent arena); else a grain of
            // solid and translucent quads, and one of translucent quads alone.
            let mut sections = if split {
                vec![
                    section((0, a), (0, 0), 64, 64),
                    section((0, 0), (0, GRAIN), 0, 64),
                    section((0, b), (0, 0), 64, 0),
                ]
            } else {
                vec![
                    section((0, a), (0, a + 128), 32, 32),
                    section((0, b), (0, b), 0, 64),
                ]
            };
            // A range's first and last vertex hold its section's number, and the
            // first translucent one of a mixed range that plus 100.
            let write = |(page, at): (u32, u64), value: usize| {
                let bytes = (value as u32).to_le_bytes();
                queue.write_buffer(arena.buffer(page), at * stride, &bytes);
            };
            for (i, s) in sections.iter().enumerate() {
                if let Some((page, start, len)) = s.vertex_ranges(split).0 {
                    write((page, start), i);
                    write((page, start + len - 1), i);
                    if !split && s.solid > 0 && s.translucent > 0 {
                        write(s.translucent_at, 100 + i);
                    }
                }
            }
            let before: Vec<_> = sections
                .iter()
                .map(|s| (s.page, s.start, s.translucent_at))
                .collect();
            // The sections with solid quads have records, on page 0, each with
            // its cell's box.
            let mut records = gpu_culling::Records::default();
            for (i, s) in sections.iter_mut().enumerate() {
                if s.solid > 0 {
                    s.gpu_id = Some(records.insert(s.record((i as i32, 0, 0), None)));
                }
            }
            let recorded = records.live() as u32;
            assert_eq!(records.page_sections(), [recorded], "split {split}");
            arena.close(0);
            let mut encoder = device.create_command_encoder(&Default::default());
            let meshes = sections.iter_mut().map(|s| (s, None));
            let mut budget = u64::MAX;
            assert!(move_off_page(
                &mut arena,
                &mut encoder,
                None,
                Some(&mut records),
                None,
                meshes,
                0,
                Part::Section { split },
                &mut budget
            ));
            queue.submit([encoder.finish()]);
            let word =
                |(page, at): (u32, u64)| read(&device, &queue, arena.buffer(page), at * stride);
            for (i, s) in sections.iter().enumerate() {
                // Its record names its solid quads where they are now, its box kept.
                let record = (s.solid > 0).then(|| s.record((i as i32, 0, 0), None));
                let held = s.gpu_id.and_then(|id| records.at(id));
                assert_eq!(held, record.as_ref(), "split {split}, section {i}");
                let Some((page, start, len)) = s.vertex_ranges(split).0 else {
                    assert_eq!(
                        (s.page, s.start, s.translucent_at),
                        before[i],
                        "split {split}"
                    );
                    continue;
                };
                assert_eq!(page, 1, "split {split}");
                assert_eq!(word((page, start)), i as u32);
                assert_eq!(word((page, start + len - 1)), i as u32);
                if !split {
                    assert_eq!(s.translucent_at, (page, start + u64::from(s.solid) * 4));
                    if s.solid > 0 {
                        assert_eq!(word(s.translucent_at), 100 + i as u32);
                    }
                }
            }
            // Page 0's count went to page 1 with them.
            assert_eq!(records.page_sections(), [0, recorded], "split {split}");
            // Page 0 empties without a range given twice, and page 1 took a grain
            // per section moved: one is left.
            arena.trim();
            assert!(!arena.has_page(0), "split {split}");
            assert!(arena.alloc_existing(GRAIN).is_some(), "split {split}");
            assert_eq!(arena.alloc_existing(GRAIN), None, "split {split}");
        }
    }

    /// Flat draws find a section's origin by the id its blocks name, in the section arena's
    /// tables and, split, in the translucent arena's (`flat::TRANSLUCENT_KEYS`). Translucent
    /// quads a shrink moves (`move_off_page`) keep naming their section, or flat draws would
    /// put them at another section's origin.
    #[test]
    #[ignore = "daily"]
    fn moved_translucent_quads_keep_their_section_s_flat_id() {
        let _gpu = crate::gfx::test_gpu::lock();
        use super::super::{Part, SectionGpu, flat, move_off_page, upload::Uploads};
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(
                "@vertex fn vs() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0); }
                 @fragment fn fs() -> @location(0) vec4<f32> { return vec4<f32>(0.0); }"
                    .into(),
            ),
        });
        let terrain_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[],
        });
        let pipeline = |layout: &wgpu::PipelineLayout, label: &str, _: &str, _: &str, _, _, _| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::TextureFormat::Rgba8Unorm.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipeline = &pipeline;
        let solid = |layout: &wgpu::PipelineLayout, label: &str, _: &str, _: &str, _| {
            super::super::SolidPipeline {
                plain: pipeline(layout, label, "", "", None, None, true),
                hdr: None,
            }
        };
        let mut flat = flat::Flat::new(
            &device,
            &terrain_layout,
            4 * GRAIN,
            0,
            false,
            pipeline,
            solid,
        );
        let stride = std::mem::size_of::<crate::mesher::TerrainVertex>() as u64;
        let mut translucent = Arena::translucent(&device, stride, 4 * GRAIN);
        translucent.page_limit = 4 * GRAIN;
        flat.set_translucent_page_vertices(translucent.page_vertices());
        let mut uploads = Uploads::new(&device);
        let mut encoder = device.create_command_encoder(&Default::default());
        // Page 0: another section's grain, then this one's two; page 1: a grain taken.
        let (_, other) = alloc(&mut translucent, &device, &queue, GRAIN).unwrap();
        let (_, at) = alloc(&mut translucent, &device, &queue, 2 * GRAIN).unwrap();
        let (_, rest) = alloc(&mut translucent, &device, &queue, GRAIN).unwrap();
        assert_eq!(
            alloc(&mut translucent, &device, &queue, GRAIN),
            Some((1, 0))
        );
        translucent.release(0, rest, GRAIN);
        let key = |page: u32| page + flat::TRANSLUCENT_KEYS;
        let other_id = flat.add(&device, &mut encoder, &mut uploads, key(0), other, GRAIN);
        // Its solid quads in the section arena's page 0, its translucent ones here.
        let id = flat.add(&device, &mut encoder, &mut uploads, 0, 0, GRAIN);
        flat.place(
            &device,
            &mut encoder,
            &mut uploads,
            id,
            key(0),
            at,
            2 * GRAIN,
        );
        let mut section = SectionGpu {
            page: 0,
            start: 0,
            translucent_at: (0, at),
            solid: 64,
            solid_slots: 64 * 4,
            packed: false,
            packed_far: false,
            sides: crate::mesher::Sides::unsorted(64),
            translucent: 128,
            sort: super::super::translucency::SortState::new(Vec::new()),
            sorted_indices: None,
            flat_id: Some(id),
            gpu_id: None,
            gpu_fading: false,
            fading: None,
            leaving: None,
            animated_layers: Box::new([]),
        };
        translucent.close(0);
        let mut budget = u64::MAX;
        assert!(move_off_page(
            &mut translucent,
            &mut encoder,
            Some((&mut flat, &device, &mut uploads)),
            None,
            None,
            std::iter::once((&mut section, None)),
            0,
            Part::Translucent,
            &mut budget
        ));
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        let (page, start) = section.translucent_at;
        assert_eq!(page, 1);
        assert_eq!(section.flat_id, Some(id));
        let named =
            |page: u32, grain: u64| read(&device, &queue, flat.blocks(key(page)), grain * 4);
        for grain in start / GRAIN..(start / GRAIN + 2) {
            assert_eq!(named(1, grain), id, "grain {grain} of its new range");
        }
        // The section arena's table and the other section's grain are untouched.
        assert_eq!(read(&device, &queue, flat.blocks(0), 0), id);
        assert_eq!(named(0, other / GRAIN), other_id);
    }

    /// Draws bind a large page up to the end of its last range in use, a grain at
    /// least: wgpu clears what a binding covers and nothing wrote when the frame is
    /// submitted, so a grown page bound whole had its new tail cleared on the GPU.
    #[test]
    #[ignore = "daily"]
    fn large_pages_are_bound_up_to_their_last_range_in_use() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut arena = Arena::translucent(&device, 24, GRAIN);
        let ranges: Vec<_> = (0..3)
            .map(|_| alloc(&mut arena, &device, &queue, GRAIN).unwrap())
            .collect();
        // The third grain grew the page to four.
        assert_eq!(arena.buffer(0).size(), 4 * GRAIN * 24);
        assert_eq!(arena.binding(0).size(), 3 * GRAIN * 24);
        // A free range before the last in use stays bound, none after it; an empty
        // page binds a grain (wgpu refuses an empty slice).
        arena.release(0, ranges[1].1, GRAIN);
        assert_eq!(arena.binding(0).size(), 3 * GRAIN * 24);
        arena.release(0, ranges[2].1, GRAIN);
        assert_eq!(arena.binding(0).size(), GRAIN * 24);
        arena.release(0, ranges[0].1, GRAIN);
        assert_eq!(arena.binding(0).size(), GRAIN * 24);
    }

    #[test]
    #[ignore = "daily"]
    fn empty_pages_are_reclaimed_without_moving_live_ranges() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut arena = Arena::new(&device, 4, GRAIN, false);
        arena.page_limit = 2 * GRAIN;
        assert_eq!(arena.bytes(), 0);
        let (first, a) = alloc(&mut arena, &device, &queue, GRAIN).unwrap();
        let (_, b) = alloc(&mut arena, &device, &queue, GRAIN).unwrap();
        let (live, c) = alloc(&mut arena, &device, &queue, 2 * GRAIN).unwrap();
        let buffer = arena.buffer(live).clone();
        let data = [1u8, 2, 3, 4];
        queue.write_buffer(&buffer, c * 4, &data);
        assert_eq!(arena.bytes(), 4 * GRAIN * 4);
        arena.release(first, a, GRAIN);
        arena.trim();
        assert_eq!(arena.bytes(), 4 * GRAIN * 4);
        arena.release(first, b, GRAIN);
        arena.trim();
        assert_eq!(arena.bytes(), 2 * GRAIN * 4);
        assert_eq!(arena.buffer(live), &buffer);
        let (reused, d) = alloc(&mut arena, &device, &queue, GRAIN).unwrap();
        assert_eq!(reused, first);

        let (tx, rx) = std::sync::mpsc::channel();
        wgpu::util::DownloadBuffer::read_buffer(
            &device,
            &queue,
            &arena.buffer(live).slice(c * 4..c * 4 + 4),
            move |result| tx.send(result.unwrap().to_vec()).unwrap(),
        );
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        assert_eq!(rx.recv().unwrap(), data);
        arena.release(reused, d, GRAIN);
        arena.release(live, c, 2 * GRAIN);
        arena.trim();
        assert_eq!(arena.bytes(), 0);
        assert!(arena.pages.is_empty());
    }

    /// Every arena's pages stay within its cap and the device's limits: the
    /// whole-page storage bindings of flat draws and shader packs included.
    #[test]
    #[ignore = "daily"]
    fn pages_stay_within_their_caps_and_the_device_limits() {
        let _gpu = crate::gfx::test_gpu::lock();
        let devices = devices();
        if devices.is_empty() {
            eprintln!("no GPU adapter: skipped");
            return;
        }
        let bytes = |a: &Arena| a.page_vertices() * a.stride;
        for (device, _) in &devices {
            let limits = device.limits();
            for storage in [false, true] {
                for arena in [
                    Arena::new(device, 24, GRAIN, storage),
                    Arena::indices(device, GRAIN, storage),
                ] {
                    assert!(bytes(&arena) <= PAGE_BYTES.min(limits.max_buffer_size));
                    let binding = limits.max_storage_buffer_binding_size;
                    assert!(!storage || bytes(&arena) <= binding);
                }
            }
            for large in [
                Arena::translucent(device, 24, GRAIN),
                Arena::translucent_indices(device, GRAIN),
            ] {
                assert!(bytes(&large) <= LARGE_PAGE_BYTES.min(limits.max_buffer_size));
                assert!(!large.usage.contains(wgpu::BufferUsages::STORAGE));
            }
        }
    }

    /// The translucent arena comes with the split layout alone, and only then
    /// are the index pages large, unless flat draws (`flat`) bind them as
    /// storage. Otherwise, as while a shader pack's terrain draws flat (gfx's
    /// `translucent_split`), translucent quads keep to the section arena.
    #[test]
    #[ignore = "daily"]
    fn translucent_arenas_follow_the_layout() {
        let _gpu = crate::gfx::test_gpu::lock();
        let devices = devices();
        if devices.is_empty() {
            eprintln!("no GPU adapter: skipped");
            return;
        }
        let mut exercised = false;
        for (device, _) in &devices {
            let limits = device.limits();
            let large = limits.max_buffer_size > PAGE_BYTES;
            exercised |= large;
            for flat in [false, true] {
                for split in [false, true] {
                    let case = format!("large {large}, flat {flat}, split {split}");
                    let (indices, translucent) =
                        Arena::translucent_arenas(device, 24, flat, split, false);
                    assert_eq!(translucent.is_some(), split, "{case}");
                    let bytes = indices.page_vertices() * 4;
                    let storage = indices.usage.contains(wgpu::BufferUsages::STORAGE);
                    assert_eq!(storage, flat, "{case}");
                    assert!(!storage || bytes <= limits.max_storage_buffer_binding_size);
                    assert_eq!(bytes > PAGE_BYTES, split && !flat && large, "{case}");
                    if let Some(t) = translucent {
                        assert_eq!(t.page_vertices() * 24 > PAGE_BYTES, large, "{case}");
                    }
                }
            }
        }
        if !exercised {
            eprintln!("buffers end at PAGE_BYTES here: large pages not exercised");
        }
    }

    /// Pages double up to `PAGE_BYTES`, then grow by `PAGE_BYTES` at most.
    #[test]
    #[ignore = "daily"]
    fn large_pages_grow_by_bounded_steps() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, _)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut arena = Arena::translucent(&device, 24, GRAIN);
        // Exercise the policy past the test device's own buffer limit.
        arena.page_limit = LARGE_PAGE_BYTES / 24 / GRAIN * GRAIN;
        let step = if cfg!(all(target_os = "android", target_pointer_width = "32")) {
            (8 * 1024 * 1024 / 24) / GRAIN * GRAIN
        } else {
            PAGE_BYTES / 24
        };
        assert_eq!(arena.grown(1 << 18, GRAIN), 1 << 19);
        assert_eq!(arena.grown(step, GRAIN), 2 * step);
        assert_eq!(arena.grown(3 * step, GRAIN), 4 * step);
        assert_eq!(arena.grown(3 * step, step + GRAIN), 4 * step + GRAIN);
        assert_eq!(
            arena.grown(arena.page_limit - GRAIN, GRAIN),
            arena.page_limit
        );
    }

    /// A large page far larger than its ranges in use moves into a new page of their
    /// size (`begin_shrink`) over frames, through `move_off_page`: a budget a call,
    /// its first range whatever its size, data and all, while new ranges, writes and
    /// releases go on around the moves in one encoder, as the renderer records them.
    /// The other range of each mesh stays; the emptied page takes no new range until
    /// `trim` returns it. Translucent vertices and sorted indices alike.
    #[test]
    #[ignore = "daily"]
    fn a_large_page_moves_into_one_of_the_size_its_ranges_get() {
        let _gpu = crate::gfx::test_gpu::lock();
        use super::super::{Part, SectionGpu, begin_shrink, move_off_page};
        // Where system memory could take the new page, it must not.
        let Some((device, queue)) = device_with(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS) else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        for (mut arena, part) in [
            (Arena::translucent(&device, 24, GRAIN), Part::Translucent),
            (Arena::translucent_indices(&device, GRAIN), Part::Indices),
        ] {
            let indices = matches!(part, Part::Indices);
            let stride = arena.stride;
            // 64 quads a mesh: their vertices, or their sorted indices' range.
            let len: u64 = if indices {
                super::super::translucency::index_words(64)
            } else {
                64 * 4
            };
            let span = len.next_multiple_of(GRAIN);
            // Its range here at `at`; the other one names a page that is not there.
            let mesh = |at: (u32, u64), solid: u32, translucent: u32| SectionGpu {
                page: 0,
                start: 0,
                translucent_at: if indices { (7, 7) } else { at },
                solid,
                solid_slots: u64::from(solid) * 4,
                packed: false,
                packed_far: false,
                sides: crate::mesher::Sides::unsorted(solid),
                translucent,
                sort: super::super::translucency::SortState::new(Vec::new()),
                sorted_indices: (translucent > 0).then_some(if indices { at } else { (7, 7) }),
                flat_id: None,
                gpu_id: None,
                gpu_fading: false,
                fading: None,
                leaving: None,
                animated_layers: Box::new([]),
            };
            let mut uploads = super::super::upload::Uploads::new(&device);
            let mut encoder = device.create_command_encoder(&Default::default());
            // As the renderer writes: through a belt, in the encoder's order.
            let mut write = |encoder: &mut _, buffer: &wgpu::Buffer, at: u64, value: u32| {
                uploads.buffer(encoder, buffer, at * stride, &value.to_le_bytes())
            };
            // Sixteen meshes with their number at both ends of their range, and one
            // of solid quads alone (nothing here).
            let mut meshes: Vec<(u32, SectionGpu)> = (0..16)
                .map(|i| {
                    let at = arena.alloc(&device, &mut encoder, len).unwrap();
                    write(&mut encoder, arena.buffer(at.0), at.1, i);
                    write(&mut encoder, arena.buffer(at.0), at.1 + len - 1, i);
                    (i, mesh(at, 0, 64))
                })
                .collect();
            meshes.push((99, mesh((0, 0), 64, 0)));
            // Grown past `SHRINK_MIN_BYTES` in the same encoder (the writes before
            // reach the grown buffer), then mostly freed, as after a teleport.
            let big = (64u64 << 20).div_ceil(stride);
            let at = arena.alloc(&device, &mut encoder, big).unwrap();
            arena.release(at.0, at.1, big);
            for (_, s) in meshes.extract_if(.., |(i, _)| ![0, 3, 6, 9, 12, 99].contains(i)) {
                let (page, start, n) = part.of(&s).unwrap();
                arena.release(page, start, n);
            }
            // No video memory for the new page: nothing changes, nothing spills.
            arena.video_memory_full = true;
            let held = meshes.iter_mut().map(|(_, s)| s);
            assert_eq!(begin_shrink(&mut arena, &device, held, part), Some(false));
            assert_eq!((arena.closing(), arena.pages.len()), (None, 1));
            assert!(!arena.spilled);
            arena.video_memory_full = false;
            let held = meshes.iter_mut().map(|(_, s)| s);
            assert_eq!(begin_shrink(&mut arena, &device, held, part), Some(true));
            assert_eq!(arena.closing(), Some(0));
            // Twice the five meshes' ranges.
            assert_eq!(arena.pages[1].as_ref().unwrap().capacity, 10 * span);
            // New ranges go to the new page meanwhile.
            let upload = arena.alloc(&device, &mut encoder, GRAIN).unwrap();
            assert_eq!(upload.0, 1);
            write(&mut encoder, arena.buffer(1), upload.1, 77);
            // Moves what page 0 holds within `budget`: how many meshes page 1 has then.
            let moved = |arena: &mut Arena,
                         encoder: &mut _,
                         meshes: &mut [(u32, SectionGpu)],
                         budget: &mut u64| {
                let held = meshes.iter_mut().map(|(_, s)| (s, None));
                assert!(move_off_page(
                    arena, encoder, None, None, None, held, 0, part, budget
                ));
                let on = |s: &SectionGpu| part.of(s).is_some_and(|r| r.0 == 1);
                meshes.iter().filter(|(_, s)| on(s)).count()
            };
            let mut budget = 2 * len * stride;
            let on = moved(&mut arena, &mut encoder, &mut meshes, &mut budget);
            assert_eq!((on, budget), (2, 0));
            // Out of budget, a call still moves its first range.
            let on = moved(&mut arena, &mut encoder, &mut meshes, &mut budget);
            assert_eq!(on, 3);
            // The sorter writes where #0 is now; a mesh still on the old page goes.
            let (page, start, _) = part.of(&meshes[0].1).unwrap();
            write(&mut encoder, arena.buffer(page), start, 100);
            let gone = meshes
                .iter()
                .position(|(_, s)| part.of(s).is_some_and(|r| r.0 == 0));
            let (page, start, n) = part.of(&meshes.remove(gone.unwrap()).1).unwrap();
            arena.release(page, start, n);
            budget = u64::MAX;
            let on = moved(&mut arena, &mut encoder, &mut meshes, &mut budget);
            assert_eq!(on, 4);
            // Emptied, it stays closed until `trim`.
            assert_eq!((arena.used(0), arena.closing()), (0, Some(0)));
            uploads.finish(&encoder);
            queue.submit([encoder.finish()]);
            let word = |page, at: u64| read(&device, &queue, arena.buffer(page), at * stride);
            for (i, s) in &meshes {
                let Some((page, start, n)) = part.of(s) else {
                    // Solid quads alone: as it was.
                    let at = if indices { (7, 7) } else { (0, 0) };
                    assert_eq!((*i, s.translucent_at, s.sorted_indices), (99, at, None));
                    continue;
                };
                assert_eq!(page, 1);
                assert_eq!(word(page, start), if *i == 0 { 100 } else { *i });
                assert_eq!(word(page, start + n - 1), *i);
                // Its other range stays where it was.
                assert!(s.translucent_at == (7, 7) || s.sorted_indices == Some((7, 7)));
            }
            assert_eq!(word(upload.0, upload.1), 77);
            arena.trim();
            assert!(!arena.has_page(0));
            assert_eq!(arena.closing(), None);
            assert_eq!(arena.bytes(), 10 * span * stride);
        }
    }

    /// Large pages shrink when a page of their ranges in use (what `grown` makes of
    /// them, at least the first page's size) halves them or is `PAGE_BYTES`
    /// smaller: at the smallest page that shrinks and at the largest.
    #[test]
    #[ignore = "daily"]
    fn large_pages_shrink_when_that_halves_them_or_saves_a_page() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, _)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut arena = Arena::translucent(&device, 24, 1 << 18);
        arena.page_limit = LARGE_PAGE_BYTES / 24 / GRAIN * GRAIN;
        let (limit, step) = (arena.page_limit, PAGE_BYTES / 24);
        // `oversized` looks at the counts only: a small buffer stands in.
        let buffer = try_create(&device, "Stand-in page", 4, wgpu::BufferUsages::VERTEX).unwrap();
        let mut shrinks = |capacity: u64, used: u64, host: bool| {
            let free = FreeList(BTreeMap::from([(used, capacity - used)]));
            let buffer = buffer.clone();
            arena.pages = vec![Some(Page {
                sources: None,
                normals: None,
                buffer,
                capacity,
                free,
                host,
            })];
            arena.oversized().map(|(_, to)| to)
        };
        let least = (64u64 << 20).div_ceil(24).next_multiple_of(GRAIN);
        let quarter = least / 4 / GRAIN * GRAIN;
        assert_eq!(shrinks(least, quarter, false), Some(2 * quarter));
        assert_eq!(shrinks(least, quarter + GRAIN, false), None);
        let used = (limit - 2 * step) / GRAIN * GRAIN;
        let target = (used + step).next_multiple_of(GRAIN);
        assert_eq!(shrinks(limit, used, false), Some(target));
        assert_eq!(shrinks(limit, used + GRAIN, false), None);
        // The page it leads to, holding the same, is not oversized.
        assert_eq!(shrinks(target, used, false), None);
        // Not below the first page's size; smaller pages and empty ones stay.
        assert_eq!(shrinks(least, GRAIN, false), Some(1 << 18));
        assert_eq!(shrinks(least - GRAIN, GRAIN, false), None);
        assert_eq!(shrinks(least, 0, false), None);
        // One in system memory goes back to video memory; none while one closes.
        assert_eq!(shrinks(least, quarter, true), Some(2 * quarter));
        arena.closing = Some(0);
        assert_eq!(arena.oversized(), None);
    }

    #[test]
    #[ignore = "daily"]
    fn clearing_an_arena_releases_buffers_and_can_allocate_again() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        for mut arena in [
            Arena::new(&device, 28, GRAIN, false),
            Arena::translucent(&device, 24, GRAIN),
            Arena::indices(&device, GRAIN, false),
            Arena::translucent_indices(&device, GRAIN),
        ] {
            alloc(&mut arena, &device, &queue, GRAIN).unwrap();
            assert_eq!(arena.bytes(), arena.stride * GRAIN);
            arena.clear();
            assert_eq!(arena.bytes(), 0);
            assert_eq!(alloc(&mut arena, &device, &queue, GRAIN), Some((0, 0)));
            assert_eq!(arena.bytes(), arena.stride * GRAIN);
        }
    }

    #[test]
    fn free_ranges_coalesce() {
        let mut free = FreeList::new(4 * GRAIN);
        let a = free.take(GRAIN).unwrap();
        let b = free.take(2 * GRAIN).unwrap();
        let c = free.take(GRAIN).unwrap();
        assert_eq!((a, b, c), (0, GRAIN, 3 * GRAIN));
        assert_eq!(free.take(1), None);
        free.give(a, GRAIN);
        free.give(c, GRAIN);
        // Two holes of one grain: a two-grain request does not fit.
        assert_eq!(free.take(2 * GRAIN), None);
        free.give(b, 2 * GRAIN);
        assert_eq!(free, FreeList::new(4 * GRAIN));
    }

    #[test]
    fn many_ranges_given_at_once_coalesce_as_one_by_one() {
        let fill = || {
            let mut free = FreeList::new(1 << 30);
            let taken: Vec<(u64, u64)> = (0..500u64)
                .map(|i| {
                    let len = GRAIN * (1 + i * 7 % 5);
                    (free.take(len).unwrap(), len)
                })
                .collect();
            for &(start, len) in taken.iter().step_by(3) {
                free.give(start, len);
            }
            (free, taken)
        };
        // Every other range of those still taken, in a scattered order.
        let (mut one_by_one, taken) = fill();
        let (mut at_once, _) = fill();
        let mut given: Vec<(u64, u64)> = (0..taken.len())
            .filter(|i| i % 3 != 0 && i % 2 == 0)
            .map(|i| taken[i])
            .collect();
        given.sort_by_key(|&(start, _)| start.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        assert!(given.len() >= 64);
        for &(start, len) in &given {
            one_by_one.give(start, len);
        }
        at_once.give_all(given);
        assert_eq!(at_once, one_by_one);
        // The rest too: everything is free again, in one range.
        let rest: Vec<(u64, u64)> = (0..taken.len())
            .filter(|i| i % 3 != 0 && i % 2 != 0)
            .map(|i| taken[i])
            .collect();
        at_once.give_all(rest);
        assert_eq!(at_once, FreeList::new(1 << 30));
    }

    #[test]
    fn first_fit_reuses_the_lowest_hole() {
        let mut free = FreeList::new(8 * GRAIN);
        let a = free.take(GRAIN).unwrap();
        let _b = free.take(GRAIN).unwrap();
        free.give(a, GRAIN);
        assert_eq!(free.take(GRAIN), Some(a));
    }

    fn read(device: &wgpu::Device, queue: &wgpu::Queue, buffer: &wgpu::Buffer, offset: u64) -> u32 {
        let (tx, rx) = std::sync::mpsc::channel();
        wgpu::util::DownloadBuffer::read_buffer(
            device,
            queue,
            &buffer.slice(offset..offset + 4),
            move |result| tx.send(result.unwrap().to_vec()).unwrap(),
        );
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        u32::from_le_bytes(rx.recv().unwrap()[..4].try_into().unwrap())
    }

    #[test]
    #[ignore = "daily"]
    fn full_video_memory_spills_to_system_memory() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device_with(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS) else {
            return;
        };
        if !device
            .features()
            .contains(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS)
        {
            crate::gfx::test_gpu::skip_or_fail(
                "full_video_memory_spills_to_system_memory: adapter lacks MAPPABLE_PRIMARY_BUFFERS",
            );
            return;
        }
        let mut arena = Arena::indices(&device, GRAIN, false);
        let (page, start) = alloc(&mut arena, &device, &queue, GRAIN).unwrap();
        queue.write_buffer(arena.buffer(page), start * 4, &7u32.to_le_bytes());
        arena.video_memory_full = true;
        // The full page can't grow in video memory: it moves to system
        // memory with its contents, and new ranges come from there.
        let (grown, next) = alloc(&mut arena, &device, &queue, GRAIN).unwrap();
        assert!(arena.spilled);
        assert_eq!(grown, page);
        assert!(
            arena
                .buffer(page)
                .usage()
                .contains(wgpu::BufferUsages::MAP_WRITE)
        );
        queue.write_buffer(arena.buffer(grown), next * 4, &9u32.to_le_bytes());
        assert_eq!(read(&device, &queue, arena.buffer(page), start * 4), 7);
        assert_eq!(read(&device, &queue, arena.buffer(grown), next * 4), 9);
        // Compaction never moves terrain into a page in system memory.
        assert!(arena.pages[page as usize].as_ref().unwrap().host);
        assert_eq!(arena.alloc_moved(GRAIN), None);
    }

    #[test]
    #[ignore = "daily"]
    fn no_memory_left_is_not_an_error() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            return;
        };
        let mut arena = Arena::indices(&device, GRAIN, false);
        alloc(&mut arena, &device, &queue, GRAIN).unwrap();
        arena.video_memory_full = true;
        // Without mappable primary buffers nothing can spill: the request
        // fails, and the arena keeps what it has.
        assert_eq!(alloc(&mut arena, &device, &queue, GRAIN), None);
        assert_eq!(arena.bytes(), GRAIN * 4);
        arena.release(0, 0, GRAIN);
        assert_eq!(alloc(&mut arena, &device, &queue, GRAIN), Some((0, 0)));
    }
}
