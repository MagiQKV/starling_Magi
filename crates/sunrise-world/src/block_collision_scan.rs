//! Lazy block collision selection in vanilla cursor/query order. Providers own
//! chunk availability, state metadata, suffocation predicates and context dispatch.
use crate::{collision_context::CollisionContext, registry::BlockStateId};
use sunrise_core::{
    geometry::{Aabb, ShapeError, Vec3, VoxelShape},
    position::{BlockPos, ChunkPos},
};

#[derive(Clone, Copy, Debug)]
pub struct CollisionBlock {
    pub state: BlockStateId,
    pub large_collision_shape: bool,
    pub moving_piston: bool,
    /// The shape is empty under every context (air, plants): a scan skips
    /// the block without asking for its shape. Providers whose shapes come
    /// from elsewhere leave it false.
    pub empty_shape: bool,
}

pub trait BlockCollisionWorld {
    type Error;
    type Chunk: Copy;
    /// None is a missing collision chunk; native iteration retries missing chunks.
    fn collision_chunk(&mut self, position: ChunkPos) -> Result<Option<Self::Chunk>, Self::Error>;
    fn collision_block(
        &mut self,
        chunk: Self::Chunk,
        position: BlockPos,
    ) -> Result<CollisionBlock, Self::Error>;
    fn is_suffocating(
        &mut self,
        chunk: Self::Chunk,
        block: CollisionBlock,
        position: BlockPos,
    ) -> Result<bool, Self::Error>;
    /// Query against the global collision world, not the cached chunk provider.
    /// Shapes must preserve canonical block identity (including imported shapes).
    fn context_shape(
        &mut self,
        block: CollisionBlock,
        position: BlockPos,
        context: &CollisionContext<'_>,
    ) -> Result<VoxelShape, Self::Error>;
    /// Whether a block of the chunk's section `section_y` (block y >> 4) may
    /// have a large collision shape or be a moving piston: the only blocks
    /// the scan keeps outside the box's own cells. False lets the scan pass
    /// that section's outer cells without reading them; true reads them all.
    fn may_reach_out(&mut self, _chunk: Self::Chunk, _section_y: i32) -> Result<bool, Self::Error> {
        Ok(true)
    }
    /// Whether every block of the chunk's section `section_y` has an empty collision shape under
    /// every context (all air): true lets the scan pass that section's cells without reading
    /// them. False, the default, reads every cell.
    fn section_is_empty(
        &mut self,
        _chunk: Self::Chunk,
        _section_y: i32,
    ) -> Result<bool, Self::Error> {
        Ok(false)
    }
    /// Whether the chunks `collision_chunk` reports, missing or not, stay as they are for the
    /// whole scan, and asking again has no effect: true lets the scan pass the rest of a row in
    /// a missing chunk without asking, and go back to the chunk it just left without asking
    /// again. False, the default, asks at every cell of a missing chunk and at every change of
    /// chunk, as vanilla's `BlockCollisions` does.
    fn missing_chunks_stay_missing(&self) -> bool {
        false
    }
}

#[derive(Debug)]
pub enum CollisionScanError<E> {
    InvalidBounds,
    TooLarge,
    VisitBudget,
    World(E),
    Shape(ShapeError),
}
impl<E: std::fmt::Display> std::fmt::Display for CollisionScanError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidBounds => f.write_str("collision scan bounds must be finite"),
            Self::TooLarge => {
                f.write_str("collision scan exceeds the positive Java-int cursor domain")
            }
            Self::VisitBudget => f.write_str("collision scan candidate budget exhausted"),
            Self::World(error) => error.fmt(f),
            Self::Shape(error) => error.fmt(f),
        }
    }
}
impl<E: std::error::Error + 'static> std::error::Error for CollisionScanError<E> {}

#[derive(Debug)]
pub struct BlockCollisionHit {
    pub position: BlockPos,
    pub shape: VoxelShape,
}

#[derive(Clone, Copy, Debug)]
enum CellError {
    InvalidBounds,
    TooLarge,
}

/// The cursor a scan of `bounds` walks: its padded start, the box's extents in
/// cells and the cell count. `new` and [`scan_cells`] share it, so a caller
/// that sizes a budget from a box counts exactly what the scan will visit.
fn cells(bounds: Aabb) -> Result<(BlockPos, [i32; 3], usize), CellError> {
    let min = bounds.min_position();
    let max = bounds.max_position();
    if !min.is_finite() || !max.is_finite() {
        return Err(CellError::InvalidBounds);
    }
    let start = BlockPos::containing(Vec3::new(min.x - 1.0e-7, min.y - 1.0e-7, min.z - 1.0e-7))
        .offset(-1, -1, -1);
    let end = BlockPos::containing(Vec3::new(max.x + 1.0e-7, max.y + 1.0e-7, max.z + 1.0e-7))
        .offset(1, 1, 1);
    let sizes = [
        end.x.wrapping_sub(start.x).wrapping_add(1),
        end.y.wrapping_sub(start.y).wrapping_add(1),
        end.z.wrapping_sub(start.z).wrapping_add(1),
    ];
    if sizes.iter().any(|size| *size <= 0) {
        return Err(CellError::TooLarge);
    }
    let count = sizes
        .into_iter()
        .try_fold(1u64, |n, size| {
            n.checked_mul(size as u64).filter(|n| *n <= i32::MAX as u64)
        })
        .ok_or(CellError::TooLarge)? as usize;
    Ok((start, sizes, count))
}

/// The cells a scan of `bounds` visits, or `None` for a box `new` refuses
/// (`InvalidBounds`, `TooLarge`): the most a budget can usefully be.
pub fn scan_cells(bounds: Aabb) -> Option<usize> {
    cells(bounds).ok().map(|(_, _, count)| count)
}

/// Sections whose facts a scan remembers: 2 x 2 columns by two
/// sections holds every section of a box up to 16 blocks on each side.
const REACH_SECTIONS: usize = 8;

/// What a scan asked the world about one section, once.
#[derive(Clone, Copy)]
struct SectionFacts {
    at: ChunkPos,
    section_y: i32,
    /// `section_is_empty`.
    empty: bool,
    /// `may_reach_out`; not asked (false) for an empty section, whose cells are all passed.
    reaches: bool,
}

/// Columns a scan whose missing chunks stay missing remembers as missing: a box over 2 x 2 columns.
const MISSING_COLUMNS: usize = 4;

/// Entries of the per-thread cache of moved full cubes.
const MOVED_BLOCKS: usize = 256;
type MovedBlocks = [Option<(BlockPos, VoxelShape)>; MOVED_BLOCKS];
thread_local! {
    static MOVED: std::cell::RefCell<Box<MovedBlocks>> =
        std::cell::RefCell::new(Box::new(std::array::from_fn(|_| None)));
}

/// `shape.moved(offset)` for the full cube `shape` at block `p`: the same shape every time the
/// block is scanned, so a crowd standing on one floor builds it once, not once per mob per
/// tick. Direct-mapped by position; a miss builds it and takes the slot.
fn moved_block(p: BlockPos, offset: Vec3, shape: &VoxelShape) -> VoxelShape {
    let slot = (p.x.wrapping_mul(73_856_093)
        ^ p.y.wrapping_mul(19_349_663)
        ^ p.z.wrapping_mul(83_492_791)) as u32 as usize
        % MOVED_BLOCKS;
    MOVED.with(|cache| {
        let Ok(mut cache) = cache.try_borrow_mut() else {
            return shape.moved(offset);
        };
        if let Some((at, moved)) = &cache[slot]
            && *at == p
        {
            return moved.clone();
        }
        let moved = shape.moved(offset);
        cache[slot] = Some((p, moved.clone()));
        moved
    })
}

pub struct BlockCollisionScan<'w, 'c, W: BlockCollisionWorld> {
    world: &'w mut W,
    context: CollisionContext<'c>,
    bounds: Aabb,
    only_suffocating: bool,
    start: BlockPos,
    sizes: [usize; 3],
    index: usize,
    /// The cell at `index`, relative to `start` (x fastest, then y, then z).
    cursor: [usize; 3],
    count: usize,
    budget: usize,
    /// The last cell's chunk and its section's facts: the cells of a row in one chunk share
    /// them, so most cells need one comparison.
    here: Option<(W::Chunk, SectionFacts)>,
    /// The `here` before, with `missing_stays`: a row across a chunk border goes back and forth
    /// between the two.
    there: Option<(W::Chunk, SectionFacts)>,
    /// The facts of the last sections cells were in, replaced in turn. A box
    /// across a chunk border goes back and forth between two columns on every
    /// row, so one remembered section is asked again at each crossing.
    sections: [Option<SectionFacts>; REACH_SECTIONS],
    sections_next: usize,
    /// With `missing_stays`, the columns `collision_chunk` reported missing, replaced in turn.
    missing: [Option<ChunkPos>; MISSING_COLUMNS],
    missing_next: usize,
    /// `missing_chunks_stay_missing`, asked once.
    missing_stays: bool,
    failed: bool,
}
impl<'w, 'c, W: BlockCollisionWorld> BlockCollisionScan<'w, 'c, W> {
    /// Finite bounds and a positive-Java-int candidate volume are supported.
    /// Budget counts every cursor cell, including skipped corners. After an error
    /// iteration terminates; already performed queries are not rolled back.
    pub fn new(
        world: &'w mut W,
        context: CollisionContext<'c>,
        bounds: Aabb,
        only_suffocating: bool,
        candidate_budget: usize,
    ) -> Result<Self, CollisionScanError<W::Error>> {
        let (start, sizes, count) = cells(bounds).map_err(|error| match error {
            CellError::InvalidBounds => CollisionScanError::InvalidBounds,
            CellError::TooLarge => CollisionScanError::TooLarge,
        })?;
        let missing_stays = world.missing_chunks_stay_missing();
        Ok(Self {
            world,
            context,
            bounds,
            only_suffocating,
            start,
            sizes: sizes.map(|s| s as usize),
            index: 0,
            cursor: [0; 3],
            count,
            budget: candidate_budget,
            here: None,
            there: None,
            sections: [None; REACH_SECTIONS],
            sections_next: 0,
            missing: [None; MISSING_COLUMNS],
            missing_next: 0,
            missing_stays,
            failed: false,
        })
    }

    /// Advance to the next hit with its untranslated local block shape.
    pub fn next_at(&mut self) -> Result<Option<BlockCollisionHit>, CollisionScanError<W::Error>> {
        if self.failed {
            return Ok(None);
        }
        match self.find_next() {
            Ok(hit) => Ok(hit),
            Err(error) => {
                self.failed = true;
                Err(error)
            }
        }
    }

    /// Advance until the first matching block, without translating its shape.
    pub fn any_hit(&mut self) -> Result<bool, CollisionScanError<W::Error>> {
        Ok(self.next_at()?.is_some())
    }

    /// Boolean collision query in scan order without translating block geometry.
    pub fn any_collision(
        world: &'w mut W,
        context: CollisionContext<'c>,
        bounds: Aabb,
        only_suffocating: bool,
        candidate_budget: usize,
    ) -> Result<bool, CollisionScanError<W::Error>> {
        Self::new(world, context, bounds, only_suffocating, candidate_budget)?.any_hit()
    }

    /// Walk the same accepted cells in scan order, without translating shapes.
    pub(crate) fn matching_positions(
        world: &'w mut W,
        context: CollisionContext<'c>,
        bounds: Aabb,
        candidate_budget: usize,
    ) -> Result<
        impl Iterator<Item = Result<BlockPos, CollisionScanError<W::Error>>>,
        CollisionScanError<W::Error>,
    > {
        let mut scan = Self::new(world, context, bounds, false, candidate_budget)?;
        Ok(std::iter::from_fn(move || {
            scan.next_at()
                .map(|hit| hit.map(|h| h.position))
                .transpose()
        }))
    }

    /// Collect accepted blocks into `out` as untranslated `UnitCube` or `TranslatedVoxel` colliders.
    pub fn collect_colliders(
        world: &'w mut W,
        context: CollisionContext<'c>,
        bounds: Aabb,
        candidate_budget: usize,
        out: &mut Vec<sunrise_core::geometry::MovementCollider>,
    ) -> Result<(), CollisionScanError<W::Error>> {
        let mut scan = Self::new(world, context, bounds, false, candidate_budget)?;
        while let Some(hit) = scan.next_at()? {
            if hit.shape.is_block() {
                out.push(sunrise_core::geometry::MovementCollider::UnitCube(
                    hit.position,
                ));
            } else {
                out.push(sunrise_core::geometry::MovementCollider::TranslatedVoxel(
                    hit.position,
                    hit.shape,
                ));
            }
        }
        Ok(())
    }

    /// The cells after the current one (cell `x` of its row, block x `block_x`) that are in the
    /// same row and chunk, never more than the budget has left: what can be passed at once.
    fn rest_in_chunk(&self, x: usize, block_x: i32) -> usize {
        (self.sizes[0] - 1 - x)
            .min(15 - (block_x & 15) as usize)
            .min(self.budget.saturating_sub(self.index))
    }

    /// The chunk and section facts of a cell in another chunk or section than the last one's;
    /// None in a missing chunk.
    fn enter(
        &mut self,
        at: ChunkPos,
        section_y: i32,
    ) -> Result<Option<(W::Chunk, SectionFacts)>, CollisionScanError<W::Error>> {
        if self.missing_stays
            && let Some((chunk, facts)) = self.there
            && facts.at == at
            && facts.section_y == section_y
        {
            std::mem::swap(&mut self.here, &mut self.there);
            return Ok(Some((chunk, facts)));
        }
        let chunk = match self.here {
            Some((chunk, facts)) if facts.at == at => chunk,
            _ if self.missing_stays && self.missing.contains(&Some(at)) => return Ok(None),
            _ => match self
                .world
                .collision_chunk(at)
                .map_err(CollisionScanError::World)?
            {
                Some(chunk) => chunk,
                None => {
                    // Vanilla forgets its chunk after a missing one and asks for it again. With
                    // `missing_stays` asking has no effect: `here` stays, as no cell of the
                    // missing chunk matches it.
                    if !self.missing_stays {
                        self.here = None;
                    } else {
                        self.missing[self.missing_next] = Some(at);
                        self.missing_next = (self.missing_next + 1) % MISSING_COLUMNS;
                    }
                    return Ok(None);
                }
            },
        };
        let facts = self.section_facts(at, chunk, section_y)?;
        self.there = self.here;
        self.here = Some((chunk, facts));
        Ok(Some((chunk, facts)))
    }

    /// The facts of the section a cell is in, asked once per section the scan enters.
    fn section_facts(
        &mut self,
        at: ChunkPos,
        chunk: W::Chunk,
        section_y: i32,
    ) -> Result<SectionFacts, CollisionScanError<W::Error>> {
        if let Some(&facts) = self
            .sections
            .iter()
            .flatten()
            .find(|facts| facts.at == at && facts.section_y == section_y)
        {
            return Ok(facts);
        }
        let empty = self
            .world
            .section_is_empty(chunk, section_y)
            .map_err(CollisionScanError::World)?;
        let reaches = !empty
            && self
                .world
                .may_reach_out(chunk, section_y)
                .map_err(CollisionScanError::World)?;
        let facts = SectionFacts {
            at,
            section_y,
            empty,
            reaches,
        };
        self.sections[self.sections_next] = Some(facts);
        self.sections_next = (self.sections_next + 1) % REACH_SECTIONS;
        Ok(facts)
    }

    /// Move the cursor `n` cells further along its row; `n` must not pass
    /// the row's end.
    fn skip(&mut self, n: usize) {
        if n == 0 {
            return;
        }
        let [width, height, _] = self.sizes;
        self.index += n;
        self.cursor[0] += n;
        if self.cursor[0] == width {
            self.cursor[0] = 0;
            self.cursor[1] += 1;
            if self.cursor[1] == height {
                self.cursor[1] = 0;
                self.cursor[2] += 1;
            }
        }
    }

    fn find_next(&mut self) -> Result<Option<BlockCollisionHit>, CollisionScanError<W::Error>> {
        while self.index < self.count {
            if self.index >= self.budget {
                return Err(CollisionScanError::VisitBudget);
            }
            let [width, height, depth] = self.sizes;
            let relative = self.cursor;
            self.index += 1;
            self.cursor[0] += 1;
            if self.cursor[0] == width {
                self.cursor[0] = 0;
                self.cursor[1] += 1;
                if self.cursor[1] == height {
                    self.cursor[1] = 0;
                    self.cursor[2] += 1;
                }
            }
            // How many of the cell's three coordinates lie on the box's outer layer.
            let kind = usize::from(relative[0] == 0 || relative[0] == width - 1)
                + usize::from(relative[1] == 0 || relative[1] == height - 1)
                + usize::from(relative[2] == 0 || relative[2] == depth - 1);
            if kind == 3 {
                continue;
            }
            let p = self
                .start
                .offset(relative[0] as i32, relative[1] as i32, relative[2] as i32);
            let chunk_position = p.chunk();
            let section_y = p.y >> 4;
            let (chunk, facts) = match self.here {
                Some((chunk, facts))
                    if facts.at == chunk_position && facts.section_y == section_y =>
                {
                    (chunk, facts)
                }
                _ => match self.enter(chunk_position, section_y)? {
                    Some(here) => here,
                    None => {
                        // A chunk that stays missing has nothing in the rest of the row's cells
                        // in it: they are passed at once, as a section without blocks is below.
                        if self.missing_stays {
                            let rest = self.rest_in_chunk(relative[0], p.x);
                            self.skip(rest);
                        }
                        continue;
                    }
                },
            };
            // A section whose blocks have no collision shape gives nothing for any cell in it,
            // inner or outer: the rest of the row in it is passed at once (never beyond the
            // budget, which still ends the scan where it would have). A far move's sweep is
            // mostly sky and chunks not loaded.
            if facts.empty {
                let rest = self.rest_in_chunk(relative[0], p.x);
                self.skip(rest);
                continue;
            }
            // An outer cell only counts for a block reaching out of its own
            // cell: most sections hold none, so their outer cells go unread
            // (the result is the same, with a fifth of the block reads for a
            // mob's box).
            if kind != 0 && !facts.reaches {
                // On a row along the box's bottom, top or sides every
                // cell is outer: the rest of it in this chunk is passed
                // at once (never beyond the budget, which still ends the
                // scan where it would have).
                if relative[1] == 0
                    || relative[1] == height - 1
                    || relative[2] == 0
                    || relative[2] == depth - 1
                {
                    let rest = self.rest_in_chunk(relative[0], p.x);
                    self.skip(rest);
                }
                continue;
            }
            let block = self
                .world
                .collision_block(chunk, p)
                .map_err(CollisionScanError::World)?;
            if self.only_suffocating
                && !self
                    .world
                    .is_suffocating(chunk, block, p)
                    .map_err(CollisionScanError::World)?
            {
                continue;
            }
            if kind == 1 && !block.large_collision_shape || kind == 2 && !block.moving_piston {
                continue;
            }
            if block.empty_shape {
                continue;
            }
            let shape = self
                .world
                .context_shape(block, p, &self.context)
                .map_err(CollisionScanError::World)?;
            let offset = Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z));
            if shape.is_block() {
                // Native adds one in floating point, including at i32::MAX.
                let top = Vec3::new(offset.x + 1.0, offset.y + 1.0, offset.z + 1.0);
                if !self.bounds.intersects_corners(offset, top) {
                    continue;
                }
            } else {
                // Shapes whose bounds miss the box share no volume with it.
                if !shape
                    .bounds()
                    .is_some_and(|b| b.move_by(offset).intersects(self.bounds))
                {
                    continue;
                }
                if !shape
                    .intersects_aabb_at(offset, self.bounds)
                    .map_err(CollisionScanError::Shape)?
                {
                    continue;
                }
            }
            return Ok(Some(BlockCollisionHit { position: p, shape }));
        }
        Ok(None)
    }
}
impl<W: BlockCollisionWorld> Iterator for BlockCollisionScan<'_, '_, W> {
    type Item = Result<BlockCollisionHit, CollisionScanError<W::Error>>;
    fn next(&mut self) -> Option<Self::Item> {
        match self.next_at() {
            Ok(Some(mut hit)) => {
                let offset = Vec3::from_block(hit.position);
                hit.shape = if hit.shape.is_block() {
                    moved_block(hit.position, offset, &hit.shape)
                } else {
                    hit.shape.moved(offset)
                };
                Some(Ok(hit))
            }
            Ok(None) => None,
            Err(error) => Some(Err(error)),
        }
    }
}
impl<W: BlockCollisionWorld> std::iter::FusedIterator for BlockCollisionScan<'_, '_, W> {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::convert::Infallible;
    use sunrise_core::geometry::MovementCollider;

    struct SingleBlockWorld {
        pos: BlockPos,
        shape: VoxelShape,
    }

    impl BlockCollisionWorld for SingleBlockWorld {
        type Error = Infallible;
        type Chunk = ();
        fn collision_chunk(&mut self, _: ChunkPos) -> Result<Option<()>, Infallible> {
            Ok(Some(()))
        }
        fn collision_block(
            &mut self,
            _: (),
            position: BlockPos,
        ) -> Result<CollisionBlock, Infallible> {
            Ok(CollisionBlock {
                state: BlockStateId(0),
                large_collision_shape: false,
                moving_piston: false,
                empty_shape: position != self.pos,
            })
        }
        fn is_suffocating(
            &mut self,
            _: (),
            _: CollisionBlock,
            _: BlockPos,
        ) -> Result<bool, Infallible> {
            Ok(false)
        }
        fn context_shape(
            &mut self,
            _: CollisionBlock,
            _: BlockPos,
            _: &CollisionContext<'_>,
        ) -> Result<VoxelShape, Infallible> {
            Ok(self.shape.clone())
        }
    }

    #[test]
    fn collect_colliders_and_any_hit_handle_non_cube_without_translating() {
        let slab = VoxelShape::from_box(Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0))).unwrap();
        let pos = BlockPos::new(3, 10, -2);
        let mut world = SingleBlockWorld {
            pos,
            shape: slab.clone(),
        };
        let hitting = Aabb::new(Vec3::new(3.2, 10.1, -1.8), Vec3::new(3.8, 10.9, -1.2));
        let missing = Aabb::new(Vec3::new(3.2, 10.6, -1.8), Vec3::new(3.8, 11.2, -1.2));
        assert!(
            BlockCollisionScan::any_collision(
                &mut world,
                CollisionContext::empty(false),
                hitting,
                false,
                1000
            )
            .unwrap()
        );
        assert!(
            !BlockCollisionScan::any_collision(
                &mut world,
                CollisionContext::empty(false),
                missing,
                false,
                1000
            )
            .unwrap()
        );
        let mut colliders = Vec::new();
        BlockCollisionScan::collect_colliders(
            &mut world,
            CollisionContext::empty(false),
            hitting,
            1000,
            &mut colliders,
        )
        .unwrap();
        assert_eq!(colliders.len(), 1);
        match &colliders[0] {
            MovementCollider::TranslatedVoxel(p, s) => {
                assert_eq!(*p, pos);
                assert!(s.same_identity(&slab));
            }
            other => panic!("expected TranslatedVoxel, got {other:?}"),
        }
        let hits: Vec<_> = BlockCollisionScan::new(
            &mut world,
            CollisionContext::empty(false),
            hitting,
            false,
            1000,
        )
        .unwrap()
        .map(Result::unwrap)
        .collect();
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].shape.bounds(),
            slab.moved(Vec3::from_block(pos)).bounds()
        );
        let mut scan = BlockCollisionScan::new(
            &mut world,
            CollisionContext::empty(false),
            hitting,
            false,
            1000,
        )
        .unwrap();
        let hit = scan.next_at().unwrap().unwrap();
        assert_eq!(hit.position, pos);
        assert!(hit.shape.same_identity(&slab));
        assert!(scan.next_at().unwrap().is_none());
        let mut limited = BlockCollisionScan::new(
            &mut world,
            CollisionContext::empty(false),
            hitting,
            false,
            0,
        )
        .unwrap();
        assert!(matches!(
            limited.next_at(),
            Err(CollisionScanError::VisitBudget)
        ));
        assert!(limited.next_at().unwrap().is_none());
    }

    /// Columns at negative chunk x are missing; one block at `solid` collides.
    struct HalfLoaded {
        stays: bool,
        asked: Vec<ChunkPos>,
        solid: BlockPos,
    }

    impl BlockCollisionWorld for HalfLoaded {
        type Error = Infallible;
        type Chunk = ChunkPos;
        fn collision_chunk(&mut self, p: ChunkPos) -> Result<Option<ChunkPos>, Infallible> {
            self.asked.push(p);
            Ok((p.x >= 0).then_some(p))
        }
        fn collision_block(
            &mut self,
            _: ChunkPos,
            position: BlockPos,
        ) -> Result<CollisionBlock, Infallible> {
            Ok(CollisionBlock {
                state: BlockStateId(1),
                large_collision_shape: false,
                moving_piston: false,
                empty_shape: position != self.solid,
            })
        }
        fn is_suffocating(
            &mut self,
            _: ChunkPos,
            _: CollisionBlock,
            _: BlockPos,
        ) -> Result<bool, Infallible> {
            Ok(false)
        }
        fn context_shape(
            &mut self,
            _: CollisionBlock,
            _: BlockPos,
            _: &CollisionContext<'_>,
        ) -> Result<VoxelShape, Infallible> {
            Ok(VoxelShape::block())
        }
        fn missing_chunks_stay_missing(&self) -> bool {
            self.stays
        }
    }

    #[test]
    fn a_missing_column_that_stays_missing_is_asked_for_once() {
        let bounds = Aabb::new(Vec3::new(-3.5, 0.5, 0.5), Vec3::new(3.5, 6.5, 3.5));
        let scan = |stays: bool, budget: usize| {
            let mut world = HalfLoaded {
                stays,
                asked: Vec::new(),
                solid: BlockPos::new(1, 3, 2),
            };
            let hits: Vec<_> = BlockCollisionScan::new(
                &mut world,
                CollisionContext::empty(false),
                bounds,
                false,
                budget,
            )
            .unwrap()
            .map(|hit| {
                hit.map(|hit| hit.position)
                    .map_err(|error| error.to_string())
            })
            .collect();
            (hits, world.asked)
        };
        let (vanilla, vanilla_asked) = scan(false, 1000);
        let (staying, staying_asked) = scan(true, 1000);
        assert_eq!(vanilla, [Ok(BlockPos::new(1, 3, 2))]);
        assert_eq!(staying, vanilla);
        for missing in [ChunkPos::new(-1, -1), ChunkPos::new(-1, 0)] {
            assert_eq!(staying_asked.iter().filter(|&&p| p == missing).count(), 1);
            assert!(vanilla_asked.iter().filter(|&&p| p == missing).count() > 1);
        }
        for budget in [0, 7, 40, 150] {
            assert_eq!(
                scan(true, budget).0,
                scan(false, budget).0,
                "budget {budget}"
            );
        }
    }
}
