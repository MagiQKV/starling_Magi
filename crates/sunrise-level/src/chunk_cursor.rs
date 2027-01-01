//! A borrowed reader of one column and its eight neighbours, each looked up at most once.
use crate::{
    chunk::{Chunk, Section, index},
    world::{World, WorldDomainRevisions},
};
use std::{
    cell::{Cell, OnceCell},
    sync::Arc,
};
use sunrise_core::{
    biome::BiomeZoom,
    position::{BlockPos, ChunkPos},
};
use sunrise_world::registry::BlockStateId;

/// The ring index of the centre column; `1..=8` name the neighbour slots `0..8`.
const CENTER: u8 = 0;

/// How a cursor answered its reads, counted only in test builds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChunkCursorStats {
    pub ring_hits: u64,
    pub ring_negative_hits: u64,
    pub ring_misses: u64,
    pub outside_ring_lookups: u64,
    pub section_hits: u64,
    pub section_misses: u64,
    pub uniform_section_hits: u64,
    pub palette_decodes: u64,
}

/// The last section a read landed in, named by ring index so it holds no borrow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LastSectionSlot {
    ring_idx: u8,
    section_idx: u16,
    base_y: i32,
    uniform: bool,
    uniform_val: u32,
}

impl LastSectionSlot {
    #[inline]
    fn holds(self, y: i32) -> bool {
        (0..16).contains(&(i64::from(y) - i64::from(self.base_y)))
    }
}

/// Where a block read lands.
enum Found<'s> {
    /// No column is loaded there.
    Missing,
    /// The column is loaded but holds no section at that height.
    Outside(&'s Chunk),
    /// The section holding the block, and the slot remembering it when it is in the ring.
    Section(&'s Section, Option<LastSectionSlot>),
}

/// [`World`] reads around one pinned column whose eight neighbours are each looked up once, answering as the world does.
pub struct ChunkCursor<'a> {
    world: &'a World,
    center: (i32, i32),
    center_chunk: Option<&'a Chunk>,
    revisions: WorldDomainRevisions,
    neighbors: [OnceCell<Option<Arc<Chunk>>>; 8],
    last_section: Cell<Option<LastSectionSlot>>,
    #[cfg(any(test, feature = "test-support"))]
    stats: Cell<ChunkCursorStats>,
}

/// The `(dx, dz)` of neighbour slot `slot`, row by row from `(-1, -1)`, the centre skipped.
#[inline]
fn slot_offset(slot: usize) -> (i64, i64) {
    let cell = (slot + usize::from(slot >= 4)) as i64;
    (cell % 3 - 1, cell / 3 - 1)
}

/// The neighbour slot at `(dx, dz)` from the centre; `None` for the centre or past the ring.
#[inline]
fn slot_at(dx: i64, dz: i64) -> Option<usize> {
    if !(-1..=1).contains(&dx) || !(-1..=1).contains(&dz) {
        return None;
    }
    match ((dz + 1) * 3 + dx + 1) as usize {
        4 => None,
        cell if cell < 4 => Some(cell),
        cell => Some(cell - 1),
    }
}

impl<'a> ChunkCursor<'a> {
    pub fn new(world: &'a World, cx: i32, cz: i32) -> Self {
        Self {
            world,
            center: (cx, cz),
            center_chunk: world.chunk_at(cx, cz),
            revisions: world.read_domain_revisions(),
            neighbors: [const { OnceCell::new() }; 8],
            last_section: Cell::new(None),
            #[cfg(any(test, feature = "test-support"))]
            stats: Cell::new(ChunkCursorStats::default()),
        }
    }

    #[inline]
    pub fn world(&self) -> &'a World {
        self.world
    }

    #[inline]
    pub fn center(&self) -> (i32, i32) {
        self.center
    }

    /// The world's read-domain revisions when the cursor was made; the borrow keeps them current.
    #[inline]
    pub fn revisions(&self) -> WorldDomainRevisions {
        self.revisions
    }

    /// Move the centre, keeping the neighbour lookups the new ring shares with the old one.
    pub fn recenter(&mut self, cx: i32, cz: i32) {
        if (cx, cz) == self.center {
            return;
        }
        let shift = (
            i64::from(cx) - i64::from(self.center.0),
            i64::from(cz) - i64::from(self.center.1),
        );
        let mut old = std::mem::replace(&mut self.neighbors, [const { OnceCell::new() }; 8]);
        for (slot, cell) in self.neighbors.iter_mut().enumerate() {
            let (dx, dz) = slot_offset(slot);
            if let Some(from) = slot_at(dx + shift.0, dz + shift.1) {
                *cell = std::mem::take(&mut old[from]);
            }
        }
        self.center = (cx, cz);
        self.center_chunk = self.world.chunk_at(cx, cz);
        self.last_section.set(None);
    }

    /// The loaded column at chunk `(cx, cz)`, as [`World::chunk_at`] finds it.
    #[inline]
    pub fn chunk(&self, cx: i32, cz: i32) -> Option<&Chunk> {
        if (cx, cz) == self.center {
            return self.ring_chunk(CENTER, cx, cz);
        }
        match self.ring(cx, cz) {
            Some(ring) => self.ring_chunk(ring, cx, cz),
            None => self.outside_ring(cx, cz),
        }
    }

    /// [`World::loaded`].
    #[inline]
    pub fn loaded(&self, x: i32, z: i32) -> bool {
        self.chunk(x >> 4, z >> 4).is_some()
    }

    /// [`World::is_loaded_at`].
    #[inline]
    pub fn is_loaded_at(&self, x: i32, y: i32, z: i32) -> bool {
        self.world.shape.contains_y(y) && self.loaded(x, z)
    }

    /// The section holding block `(x, y, z)`, if its column is loaded and holds that height.
    #[inline]
    pub fn section(&self, x: i32, y: i32, z: i32) -> Option<&Section> {
        match self.find(x, y, z) {
            Found::Section(section, _) => Some(section),
            Found::Missing | Found::Outside(_) => None,
        }
    }

    /// [`World::block`]: the world's air where no column is loaded, state 0 past its sections.
    #[inline]
    pub fn block(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        match self.find(x, y, z) {
            Found::Missing => self.world.air,
            Found::Outside(_) => BlockStateId(0),
            Found::Section(_, Some(slot)) if slot.uniform => {
                self.note(|s| s.uniform_section_hits += 1);
                BlockStateId(slot.uniform_val)
            }
            Found::Section(section, _) => {
                self.note(|s| s.palette_decodes += 1);
                BlockStateId(section.get(index(x, y, z)))
            }
        }
    }

    /// [`World::block`] under the name the block readers use.
    #[inline]
    pub fn state(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        self.block(x, y, z)
    }

    /// [`World::light`].
    #[inline]
    pub fn light(&self, x: i32, y: i32, z: i32) -> u8 {
        match self.find(x, y, z) {
            Found::Section(section, _) => section.light(index(x, y, z)),
            Found::Outside(chunk) => self.world.light_with_chunk(x, y, z, Some(chunk)),
            Found::Missing => self.world.light_with_chunk(x, y, z, None),
        }
    }

    /// [`World::noise_biome`].
    #[inline]
    pub fn noise_biome(&self, x: i32, y: i32, z: i32) -> Option<u16> {
        self.world
            .noise_biome_with_chunk(x, y, z, self.chunk(x >> 4, z >> 4))
    }

    /// [`World::biome_at`].
    #[inline]
    pub fn biome_at(&self, zoom: BiomeZoom, x: i32, y: i32, z: i32) -> Option<u16> {
        let [qx, qy, qz] = zoom.quart_at_block(BlockPos::new(x, y, z));
        self.noise_biome(qx << 2, qy << 2, qz << 2)
    }

    /// [`World::world_surface`].
    #[inline]
    pub fn world_surface(&self, x: i32, z: i32, air: impl Fn(BlockStateId) -> bool) -> i32 {
        self.world
            .world_surface_with_chunk(x, z, self.chunk(x >> 4, z >> 4), air)
    }

    /// [`World::motion_blocking`].
    #[inline]
    pub fn motion_blocking(&self, x: i32, z: i32, blocks: impl Fn(BlockStateId) -> bool) -> i32 {
        self.world
            .motion_blocking_with_chunk(x, z, self.chunk(x >> 4, z >> 4), blocks)
    }

    /// [`World::may_hold`].
    #[inline]
    pub fn may_hold(
        &self,
        lo: [i32; 3],
        hi: [i32; 3],
        matches: impl FnMut(BlockStateId) -> bool,
    ) -> bool {
        self.world
            .may_hold_with(lo, hi, |cx, cz| self.chunk(cx, cz), matches)
    }

    /// The column a collision scan enters.
    #[inline]
    pub fn collision_chunk(&self, p: ChunkPos) -> Option<&Chunk> {
        self.chunk(p.x, p.z)
    }

    /// How this cursor answered its reads so far.
    #[cfg(any(test, feature = "test-support"))]
    pub fn stats(&self) -> ChunkCursorStats {
        self.stats.get()
    }

    /// Outside test builds nothing is counted.
    #[cfg(not(any(test, feature = "test-support")))]
    pub fn stats(&self) -> ChunkCursorStats {
        ChunkCursorStats::default()
    }

    #[inline(always)]
    fn note(&self, _count: impl FnOnce(&mut ChunkCursorStats)) {
        #[cfg(any(test, feature = "test-support"))]
        {
            let mut stats = self.stats.get();
            _count(&mut stats);
            self.stats.set(stats);
        }
    }

    /// The ring index of chunk `(cx, cz)`, or `None` past the 3x3 around the centre.
    #[inline]
    fn ring(&self, cx: i32, cz: i32) -> Option<u8> {
        let dx = i64::from(cx) - i64::from(self.center.0);
        let dz = i64::from(cz) - i64::from(self.center.1);
        if (dx, dz) == (0, 0) {
            return Some(CENTER);
        }
        slot_at(dx, dz).map(|slot| slot as u8 + 1)
    }

    #[inline]
    fn ring_chunk(&self, ring: u8, cx: i32, cz: i32) -> Option<&Chunk> {
        if ring == CENTER {
            self.note_ring(self.center_chunk.is_some());
            return self.center_chunk;
        }
        let slot = &self.neighbors[usize::from(ring) - 1];
        if let Some(chunk) = slot.get() {
            self.note_ring(chunk.is_some());
            return chunk.as_deref();
        }
        self.note(|s| s.ring_misses += 1);
        slot.get_or_init(|| self.world.chunks.get(&(cx, cz)).cloned())
            .as_deref()
    }

    #[inline]
    fn note_ring(&self, present: bool) {
        if present {
            self.note(|s| s.ring_hits += 1);
        } else {
            self.note(|s| s.ring_negative_hits += 1);
        }
    }

    #[inline]
    fn outside_ring(&self, cx: i32, cz: i32) -> Option<&Chunk> {
        self.note(|s| s.outside_ring_lookups += 1);
        self.world.chunk_at(cx, cz)
    }

    /// The column a ring index has already pinned, without looking anything up.
    #[inline]
    fn pinned(&self, ring: u8) -> Option<&Chunk> {
        if ring == CENTER {
            return self.center_chunk;
        }
        self.neighbors[usize::from(ring) - 1].get()?.as_deref()
    }

    /// The section and column a read of block `(x, y, z)` lands in, through the last section.
    #[inline]
    fn find(&self, x: i32, y: i32, z: i32) -> Found<'_> {
        let (cx, cz) = (x >> 4, z >> 4);
        let ring = self.ring(cx, cz);
        if let Some(ring) = ring
            && let Some(slot) = self.last_section.get()
            && slot.ring_idx == ring
            && slot.holds(y)
        {
            self.note(|s| s.section_hits += 1);
            let chunk = self
                .pinned(ring)
                .expect("a remembered section's column stays pinned");
            return Found::Section(&chunk.sections[usize::from(slot.section_idx)], Some(slot));
        }
        let chunk = match ring {
            Some(ring) => self.ring_chunk(ring, cx, cz),
            None => self.outside_ring(cx, cz),
        };
        let Some(chunk) = chunk else {
            return Found::Missing;
        };
        let Some(s) = chunk.section_index(y) else {
            return Found::Outside(chunk);
        };
        self.note(|st| st.section_misses += 1);
        let section = &chunk.sections[s];
        Found::Section(
            section,
            ring.and_then(|ring| self.remember(ring, chunk, s, section)),
        )
    }

    /// Remember section `s` of a ring column for the next read.
    #[inline]
    fn remember(
        &self,
        ring: u8,
        chunk: &Chunk,
        s: usize,
        section: &Section,
    ) -> Option<LastSectionSlot> {
        let uniform = section.blocks.palette_len() == 1;
        let slot = LastSectionSlot {
            ring_idx: ring,
            section_idx: u16::try_from(s).ok()?,
            base_y: i32::try_from(i64::from(chunk.min_y()) + 16 * s as i64).ok()?,
            uniform,
            uniform_val: if uniform { section.blocks.get(0) } else { 0 },
        };
        self.last_section.set(Some(slot));
        Some(slot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::{LevelShape, Light};

    const STONE: u32 = 5;

    /// Paletted, uniform-stone and lit sections; (1, 1), (-1, 0) and the far columns but (3, 0), (-2, -2) missing.
    fn world(air: BlockStateId) -> World {
        let mut world = World::new(air, 0);
        let keys = (-1..=1)
            .flat_map(|cz| (-1..=1).map(move |cx| (cx, cz)))
            .filter(|key| ![(1, 1), (-1, 0)].contains(key))
            .chain([(3, 0), (-2, -2)]);
        for (cx, cz) in keys {
            let mut chunk = Chunk::empty(cx, cz);
            for i in 0..40 {
                let (lx, lz) = ((i * 7 + cx) & 15, (i * 11 + cz) & 15);
                chunk.set(lx, 64 + (i & 15), lz, 10 + (i as u32 % 6));
                chunk.set(lz, -60 + i, lx, 20 + (i as u32 % 3));
            }
            let s = chunk.section_index(16).unwrap();
            let light: Box<[u8; 4096]> = Box::new(std::array::from_fn(|i| (i * 31 + 7) as u8));
            Arc::make_mut(&mut chunk.sections[s]).light = Light::packed(light);
            let s = chunk.section_index(-64).unwrap();
            Arc::make_mut(&mut chunk.sections[s]).light = Light::Uniform(0x3A);
            for qy in 0..8 {
                for q in 0..16 {
                    chunk.set_biome_cell(q & 3, qy, q >> 2, (cx * 5 + cz + qy + q) as u16 & 7);
                }
            }
            world.chunks.insert((cx, cz), Arc::new(chunk));
        }
        let chunk = Arc::make_mut(world.chunks.get_mut(&(-1, -1)).unwrap());
        let s = chunk.section_index(0).unwrap();
        chunk.replace_blocks(s, &[STONE; 4096]);
        world
    }

    const YS: [i32; 16] = [
        i32::MIN,
        i32::MIN + 1,
        -100,
        -65,
        -64,
        -50,
        -1,
        0,
        15,
        16,
        64,
        79,
        319,
        320,
        i32::MAX - 1,
        i32::MAX,
    ];

    fn columns() -> impl Iterator<Item = (i32, i32)> {
        (-40..56)
            .step_by(5)
            .flat_map(|x| (-40..40).step_by(3).map(move |z| (x, z)))
            .chain([(i32::MIN, i32::MIN), (i32::MAX, i32::MAX), (i32::MIN, 0)])
    }

    /// Every read the cursor answers, against the world's own.
    fn assert_matches_world(world: &World, cursor: &ChunkCursor<'_>) {
        let zoom = BiomeZoom::new(sunrise_core::biome::obfuscate_seed(12345));
        for (x, z) in columns() {
            let at = (x, z, cursor.center());
            assert_eq!(cursor.loaded(x, z), world.loaded(x, z), "{at:?}");
            assert_eq!(
                cursor.chunk(x >> 4, z >> 4).map(|c| c as *const Chunk),
                world.chunk_at(x >> 4, z >> 4).map(|c| c as *const Chunk),
                "{at:?}"
            );
            assert_eq!(
                cursor.world_surface(x, z, |s| s.0 == 0),
                world.world_surface(x, z, |s| s.0 == 0),
                "{at:?}"
            );
            assert_eq!(
                cursor.motion_blocking(x, z, |s| s.0 == STONE || s.0 >= 12),
                world.motion_blocking(x, z, |s| s.0 == STONE || s.0 >= 12),
                "{at:?}"
            );
            for y in YS {
                let at = (x, y, z, cursor.center());
                assert_eq!(cursor.block(x, y, z), world.block(x, y, z), "{at:?}");
                assert_eq!(cursor.state(x, y, z), world.block(x, y, z), "{at:?}");
                assert_eq!(cursor.light(x, y, z), world.light(x, y, z), "{at:?}");
                assert_eq!(
                    cursor.is_loaded_at(x, y, z),
                    world.is_loaded_at(x, y, z),
                    "{at:?}"
                );
                assert_eq!(
                    cursor.noise_biome(x, y, z),
                    world.noise_biome(x, y, z),
                    "{at:?}"
                );
                assert_eq!(
                    cursor.biome_at(zoom, x, y, z),
                    world.biome_at(zoom, x, y, z),
                    "{at:?}"
                );
                let section = world
                    .chunk_at(x >> 4, z >> 4)
                    .and_then(|c| Some(&*c.sections[c.section_index(y)?]));
                assert_eq!(
                    cursor.section(x, y, z).map(|s| s as *const Section),
                    section.map(|s| s as *const Section),
                    "{at:?}"
                );
            }
        }
        for (lo, hi) in [
            ([0, 64, 0], [1, 65, 1]),
            ([-20, -10, -20], [-1, 20, -1]),
            ([-5, 60, -5], [40, 80, 40]),
            ([16, 70, 16], [31, 71, 31]),
            ([0, 400, 0], [0, 401, 0]),
            ([-40, -100, -40], [60, 400, 40]),
        ] {
            for wanted in [0, STONE, 12, 99] {
                assert_eq!(
                    cursor.may_hold(lo, hi, |s| s.0 == wanted),
                    world.may_hold(lo, hi, |s| s.0 == wanted),
                    "{lo:?} {hi:?} {wanted}"
                );
            }
        }
    }

    #[test]
    fn every_read_matches_the_world_around_any_centre() {
        for air in [BlockStateId(0), BlockStateId(7)] {
            let world = world(air);
            for (cx, cz) in [
                (0, 0),
                (-1, -1),
                (1, 1),
                (-1, 0),
                (5, 5),
                (i32::MIN, i32::MAX),
            ] {
                assert_matches_world(&world, &ChunkCursor::new(&world, cx, cz));
            }
        }
    }

    #[test]
    fn a_missing_column_reads_as_the_worlds_air_and_one_past_the_height_as_zero() {
        let world = world(BlockStateId(7));
        let cursor = world.chunk_cursor(0, 0);
        assert_eq!(
            cursor.block(17, 64, 17),
            BlockStateId(7),
            "(1, 1) is missing"
        );
        assert_eq!(
            cursor.block(-1, 64, 1),
            BlockStateId(7),
            "(-1, 0) is missing"
        );
        assert_eq!(cursor.block(3, i32::MIN, 3), BlockStateId(0));
        assert_eq!(cursor.block(3, i32::MAX, 3), BlockStateId(0));
        assert_eq!(cursor.block(-3, 5, -3), BlockStateId(STONE));
    }

    #[test]
    fn centre_reads_touch_no_neighbour() {
        let world = world(BlockStateId(0));
        let cursor = world.chunk_cursor(0, 0);
        for y in YS {
            for i in 0..16 {
                cursor.block(i, y, 15 - i);
                cursor.light(i, y, 15 - i);
            }
        }
        assert!(cursor.neighbors.iter().all(|slot| slot.get().is_none()));
        let stats = cursor.stats();
        assert_eq!(
            (
                stats.ring_misses,
                stats.ring_negative_hits,
                stats.outside_ring_lookups
            ),
            (0, 0, 0)
        );
        assert!(stats.section_hits > 0 && stats.ring_hits > 0, "{stats:?}");
    }

    #[test]
    fn a_missing_column_is_looked_up_once() {
        let world = world(BlockStateId(0));
        let cursor = world.chunk_cursor(0, 0);
        assert!(cursor.chunk(1, 1).is_none());
        assert!(cursor.chunk(1, 1).is_none());
        assert!(!cursor.loaded(20, 20));
        let stats = cursor.stats();
        assert_eq!((stats.ring_misses, stats.ring_negative_hits), (1, 2));
        assert!(matches!(
            cursor.neighbors[slot_at(1, 1).unwrap()].get(),
            Some(None)
        ));
        let empty = World::new(BlockStateId(0), 0);
        let cursor = empty.chunk_cursor(-4, 9);
        assert_eq!(cursor.block(-64, 0, 144), BlockStateId(0));
        assert!(cursor.chunk(-4, 9).is_none());
        let stats = cursor.stats();
        assert_eq!((stats.ring_misses, stats.ring_negative_hits), (0, 2));
    }

    #[test]
    fn neighbours_are_looked_up_once_and_far_columns_go_to_the_world() {
        let world = world(BlockStateId(0));
        let cursor = world.chunk_cursor(0, 0);
        for _ in 0..3 {
            assert!(cursor.chunk(-1, -1).is_some());
            assert!(cursor.chunk(3, 0).is_some());
        }
        let stats = cursor.stats();
        assert_eq!(
            (
                stats.ring_misses,
                stats.ring_hits,
                stats.outside_ring_lookups
            ),
            (1, 2, 3)
        );
    }

    #[test]
    fn the_last_section_answers_repeated_reads_and_uniform_sections_skip_the_palette() {
        let world = world(BlockStateId(0));
        let cursor = world.chunk_cursor(-1, -1);
        for i in 0..16 {
            assert_eq!(cursor.block(-16 + i, 3, -1 - i), BlockStateId(STONE));
        }
        let stats = cursor.stats();
        assert_eq!((stats.section_misses, stats.section_hits), (1, 15));
        assert_eq!((stats.uniform_section_hits, stats.palette_decodes), (16, 0));
        cursor.block(-16, 70, -16);
        cursor.block(-16, 71, -16);
        let stats = cursor.stats();
        assert_eq!((stats.section_misses, stats.section_hits), (2, 16));
        assert_eq!(stats.palette_decodes, 2);
    }

    #[test]
    fn recentering_keeps_the_shared_neighbours_and_reads_the_new_ring() {
        let world = world(BlockStateId(0));
        let mut cursor = world.chunk_cursor(0, 0);
        for (cx, cz) in [(1, 0), (1, -1), (1, 1), (0, 1)] {
            cursor.chunk(cx, cz);
        }
        cursor.block(5, 70, 5);
        cursor.recenter(1, 0);
        assert_eq!(cursor.center(), (1, 0));
        let kept = [(0, -1), (0, 1), (-1, 1)];
        for (dx, dz) in kept {
            assert!(cursor.neighbors[slot_at(dx, dz).unwrap()].get().is_some());
        }
        assert_eq!(
            cursor
                .neighbors
                .iter()
                .filter(|s| s.get().is_some())
                .count(),
            kept.len()
        );
        let before = cursor.stats();
        assert!(cursor.chunk(1, 1).is_none());
        assert!(cursor.chunk(1, -1).is_some());
        assert_eq!(cursor.stats().ring_misses, before.ring_misses);
        assert_matches_world(&world, &cursor);
        cursor.recenter(1, 0);
        cursor.recenter(-7, 30);
        assert!(cursor.neighbors.iter().all(|s| s.get().is_none()));
        assert_matches_world(&world, &cursor);
        cursor.recenter(i32::MAX, i32::MIN);
        assert_matches_world(&world, &cursor);
        cursor.recenter(i32::MIN, i32::MAX);
        assert_matches_world(&world, &cursor);
    }

    #[test]
    fn light_of_an_unloaded_column_reads_its_retained_border() {
        let mut world = World::new(BlockStateId(0), 0);
        let mut near = Chunk::empty(1, 0);
        near.add_light_support(4);
        world.chunks.insert((1, 0), Arc::new(near));
        let mut gone = Chunk::empty(2, 0);
        gone.lit = true;
        for s in 0..gone.sections.len() {
            let light: Box<[u8; 4096]> = Box::new(std::array::from_fn(|i| (i * 13 + s) as u8));
            Arc::make_mut(&mut gone.sections[s]).light = Light::packed(light);
        }
        world.chunks.insert((2, 0), Arc::new(gone));
        world.unload_chunk((2, 0)).unwrap();
        assert!(world.border.contains_key(&(2, 0)));
        let cursor = world.chunk_cursor(1, 0);
        for y in YS.into_iter().chain(-64..0) {
            for x in [32, 40, 47, 48, -1] {
                assert_eq!(cursor.light(x, y, 3), world.light(x, y, 3), "{x} {y}");
            }
        }
    }

    #[test]
    fn a_level_without_sky_reads_no_sky_past_its_sections() {
        let mut world = World::new(BlockStateId(0), 0);
        world.shape = LevelShape::NETHER;
        world.chunks.insert(
            (0, 0),
            Arc::new(Chunk::with_layout(0, 0, LevelShape::NETHER.column())),
        );
        let cursor = world.chunk_cursor(0, 0);
        for y in YS {
            assert_eq!(cursor.light(3, y, 3), world.light(3, y, 3), "{y}");
            assert_eq!(cursor.light(30, y, 3), world.light(30, y, 3), "{y}");
        }
    }

    #[test]
    fn the_cursor_keeps_the_revisions_it_was_made_at() {
        let world = world(BlockStateId(0));
        assert_eq!(
            world.chunk_cursor(0, 0).revisions(),
            world.read_domain_revisions()
        );
    }

    #[test]
    fn dropping_retained_border_light_moves_the_revisions_without_a_support_change() {
        let mut world = World::new(BlockStateId(0), 0);
        let mut near = Chunk::empty(1, 0);
        near.add_light_support(4);
        world.chunks.insert((1, 0), Arc::new(near));
        let mut gone = Chunk::empty(2, 0);
        gone.lit = true;
        for s in 0..gone.sections.len() {
            let light: Box<[u8; 4096]> = Box::new(std::array::from_fn(|i| (i * 13 + s) as u8));
            Arc::make_mut(&mut gone.sections[s]).light = Light::packed(light);
        }
        world.chunks.insert((2, 0), Arc::new(gone));
        world.unload_chunk((2, 0)).unwrap();
        assert!(world.border.contains_key(&(2, 0)));
        world.chunks.insert((2, 0), Arc::new(Chunk::empty(2, 0)));
        let support = world.chunks[&(2, 0)].light_support;
        let before = world.read_domain_revisions();
        world.publish_light_border((2, 0), support);
        assert!(!world.border.contains_key(&(2, 0)));
        assert_ne!(world.read_domain_revisions(), before);
        let dropped = world.read_domain_revisions();
        world.publish_light_border((2, 0), support);
        assert_eq!(
            world.read_domain_revisions(),
            dropped,
            "nothing left to drop"
        );
    }

    #[test]
    fn the_level_shape_and_air_move_the_revisions() {
        let mut world = World::new(BlockStateId(0), 0);
        let before = world.read_domain_revisions();
        world.shape.height += 16;
        let shaped = world.read_domain_revisions();
        assert_ne!(shaped, before);
        world.shape.sky_light = !world.shape.sky_light;
        assert_ne!(world.read_domain_revisions(), shaped);
        let lit = world.read_domain_revisions();
        world.air = BlockStateId(7);
        assert_ne!(world.read_domain_revisions(), lit);
        assert_eq!(world.read_domain_revisions().chunks, before.chunks);
    }

    #[test]
    fn chunk_map_revisions_move_with_what_readers_see() {
        use crate::chunk_map::{ChunkDomainRevisions, ChunkMap};
        fn grew(before: ChunkDomainRevisions, map: &ChunkMap) -> [bool; 3] {
            let now = map.domain_revisions();
            assert!(now.membership >= before.membership);
            assert!(now.content >= before.content);
            assert!(now.readiness >= before.readiness);
            [
                now.membership > before.membership,
                now.content > before.content,
                now.readiness > before.readiness,
            ]
        }
        let mut map = ChunkMap::default();
        let r = map.domain_revisions();
        map.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        assert_eq!(grew(r, &map), [true; 3], "insert");
        let r = map.domain_revisions();
        map.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        assert_eq!(grew(r, &map), [false, true, true], "replace");
        let r = map.domain_revisions();
        Arc::make_mut(map.get_mut(&(0, 0)).unwrap()).lit = true;
        assert_eq!(grew(r, &map), [false, true, true], "get_mut");
        let r = map.domain_revisions();
        map.note_lit((0, 0));
        assert_eq!(grew(r, &map), [false, true, true], "note_lit");
        let r = map.domain_revisions();
        assert!(map.get_mut(&(5, 5)).is_none());
        assert!(map.remove(&(5, 5)).is_none());
        assert_eq!(grew(r, &map), [false; 3], "a missing column");
        let r = map.domain_revisions();
        crate::light::LightWorld::set_section_light(
            &mut map,
            0,
            0,
            0,
            Light::Uniform(0),
            &mut crate::light::LightChanges::default(),
        );
        assert!(grew(r, &map)[1], "set_section_light");
        let r = map.domain_revisions();
        map.remove(&(0, 0));
        assert_eq!(grew(r, &map), [true; 3], "remove");
        let r = map.domain_revisions();
        assert_eq!(map.bump_content_revision(), map.content_revision());
        assert_eq!(grew(r, &map), [false, true, false]);
        let r = map.domain_revisions();
        assert_eq!(map.bump_readiness_revision(), map.readiness_revision());
        assert_eq!(grew(r, &map), [false, false, true]);
    }

    #[test]
    fn world_writes_move_the_content_revision() {
        let mut world = World::new(BlockStateId(0), 0);
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let before = world.content_revision();
        assert!(!world.set_stored(40, 64, 40, BlockStateId(3)));
        assert_eq!(
            world.content_revision(),
            before,
            "outside the resident columns"
        );
        assert!(world.set_stored(4, 64, 4, BlockStateId(3)));
        let stored = world.content_revision();
        assert!(stored > before);
        world
            .set_watching(4, 65, 4, BlockStateId(3), true, &[])
            .unwrap();
        assert!(world.content_revision() > stored);
        assert_eq!(world.chunk_cursor(0, 0).block(4, 65, 4), BlockStateId(3));
        let readiness = world.readiness_revision();
        world.unload_chunk((0, 0)).unwrap();
        assert!(world.readiness_revision() > readiness);
    }

    fn shorten<'a: 'b, 'b>(cursor: &'a ChunkCursor<'a>) -> &'b ChunkCursor<'b> {
        cursor
    }

    #[test]
    fn a_cursor_borrow_shortens_to_any_shorter_lifetime() {
        let world = World::new(BlockStateId(0), 0);
        let cursor = world.chunk_cursor(0, 0);
        assert_eq!(shorten(&cursor).center(), (0, 0));
    }
}
