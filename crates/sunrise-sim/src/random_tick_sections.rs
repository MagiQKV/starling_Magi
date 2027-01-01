//! Which sections of the game thread's chunks random-tick
//! (`LevelChunkSection.isRandomlyTicking`), memoized per section.
use crate::{
    blocks::BlockFacts,
    chunk::{Chunk, MIN_Y, Section},
    fast_hash::FxHashMap,
    section_mask::SectionMask,
};
use std::rc::Rc;
use std::sync::{Arc, Weak};
use sunrise_core::position::BlockPos;
use sunrise_world::{
    level::{Behaviours, RandomTickMask, StateFacts, Ticks},
    registry::BlockStateId,
};

/// The random-tick masks' phase input (`crate::parallel::phase`): each state's plain facts, read
/// only for `StateFacts::random_tick_candidate`, its own flags and fluid. The phase reaches no
/// hook, no mod state and no swappable table, so mods never make it serial.
pub struct RandomTickView<'a> {
    facts: &'a [StateFacts],
}
impl crate::parallel::sealed::Sealed for RandomTickView<'_> {}
impl crate::parallel::PhaseView for RandomTickView<'_> {}

/// A value snapshot, in ascending section order, with no per-chunk allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sections {
    mask: SectionMask,
    /// The minimum Y of section index 0 (the chunk's).
    base: i32,
}
impl Default for Sections {
    fn default() -> Self {
        Self {
            mask: SectionMask::EMPTY,
            base: MIN_Y,
        }
    }
}
impl Sections {
    /// The minimum Y of the lowest section in the set from block `min_y` up.
    pub fn from(self, min_y: i32) -> Option<i32> {
        let index = ((min_y - self.base) >> 4).max(0) as usize;
        Some(self.base + self.mask.first_from(index)? as i32 * 16)
    }
}
impl Iterator for Sections {
    type Item = i32;
    fn next(&mut self) -> Option<i32> {
        let index = self.mask.iter().next()?;
        self.mask.remove(index);
        Some(self.base + index as i32 * 16)
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.mask.len();
        (len, Some(len))
    }
}
impl ExactSizeIterator for Sections {}

/// Where [`RandomTickSections::next_hit`] is in one chunk's section loop: the block to look
/// from, the section whose draws are under way and how many of them are spent.
pub struct ChunkDraws {
    key: (i32, i32),
    speed: i32,
    max_y: i32,
    from: i32,
    section: Option<i32>,
    drawn: i32,
}
impl ChunkDraws {
    /// The loop over the chunk at `key`, from block `min_y` up to `max_y` (the level's), with
    /// `speed` (`randomTickSpeed`) draws in each ticking section.
    pub fn new(key: (i32, i32), speed: i32, min_y: i32, max_y: i32) -> Self {
        Self {
            key,
            speed,
            max_y,
            from: min_y,
            section: None,
            drawn: 0,
        }
    }
    /// A draw still owed in the section under way when its chunk is gone, to tick unfiltered as
    /// vanilla does; none when no section is under way or its draws are spent.
    pub fn owed(&mut self, ticks: &mut Ticks) -> Option<BlockPos> {
        let min_y = self.section?;
        if self.drawn >= self.speed {
            return None;
        }
        self.drawn += 1;
        Some(ticks.block_random_pos(self.key.0 * 16, min_y, self.key.1 * 16, 15))
    }
}

#[derive(Default)]
struct Cached {
    chunk: Weak<Chunk>,
    /// The section each bit of `sections` was read from.
    read: Vec<Weak<Section>>,
    sections: Sections,
    /// Each ticking section's [`RandomTickMask`], built after the section stays
    /// unchanged past its first tick and dropped when the section is read again.
    /// `Rc`, not `Arc`: the tick thread hands one out per ticking section per
    /// tick, and an atomic count on a mask out of cache stalled the whole
    /// random tick loop.
    masks: Vec<Option<Rc<RandomTickMask>>>,
    /// Ticking sections that have already survived one unchanged tick since
    /// load or edit; deferring mask construction until the second unchanged
    /// tick avoids scanning all 4,096 blocks on actively mutating sections.
    warm: SectionMask,
    /// Ticking sections whose [`RandomTickMask`] is already populated in
    /// `masks`, allowing `tick_chunk_view` to skip the section loop when all
    /// ticking sections are ready.
    built: SectionMask,
}
/// Vanilla keeps a count of randomly ticking blocks and fluids per section,
/// updated by every `setBlockState`, and ticks the sections where it is above
/// zero. Here a section's answer is read from its blocks after any edit:
/// resident chunks and sections are immutable behind `Arc` and edited through
/// `Arc::make_mut`, so a weak reference tells an edited or replaced one from
/// the one read, without retaining block data or forcing a deep copy on the
/// next edit, and prevents address reuse. An unchanged chunk costs one
/// pointer comparison; a changed one, a comparison per section and a read of
/// the sections that changed. Clear this cache whenever the gameplay facts
/// change (including resource reload).
#[derive(Default)]
pub struct RandomTickSections {
    /// Where each chunk's entry is in `entries`.
    keys: FxHashMap<(i32, i32), usize>, // LOOKUP
    /// The per-chunk answers, in the order `keys` hands them out. An index
    /// stays valid while the chunk is loaded, so the next call for the same
    /// chunk skips the map.
    entries: Vec<Option<Cached>>,
    free: Vec<usize>,
    /// The chunk last asked for, so its sections don't each pay a map lookup.
    last: Option<((i32, i32), usize)>,
}
impl RandomTickSections {
    pub fn clear(&mut self) {
        self.keys.clear();
        self.entries.clear();
        self.free.clear();
        self.last = None;
    }
    pub fn remove(&mut self, key: &(i32, i32)) {
        let Some(index) = self.keys.remove(key) else {
            return;
        };
        self.entries[index] = None;
        self.free.push(index);
        if self.last.is_some_and(|(last, _)| last == *key) {
            self.last = None;
        }
    }
    /// The sections of `chunk` holding a randomly ticking block or fluid.
    pub fn get(&mut self, key: (i32, i32), chunk: &Arc<Chunk>, facts: &BlockFacts) -> Sections {
        self.get_with(key, chunk, |id| facts.get(BlockStateId(id)).random_ticks)
    }
    fn get_with(
        &mut self,
        key: (i32, i32),
        chunk: &Arc<Chunk>,
        mut random: impl FnMut(u32) -> bool,
    ) -> Sections {
        self.refresh(key, chunk, &mut random).sections
    }
    /// Refreshes `chunk` once and borrows its ticking-section bitmask and
    /// per-section [`RandomTickMask`] slice directly (avoiding per-section
    /// refreshes and `Rc` refcount traffic).
    ///
    /// For a ticking section in `from_y..max_y` whose mask is absent: on the
    /// first tick after load or edit, leaves the slot `None` so the caller
    /// checks the drawn blocks directly instead of scanning all 4,096 blocks;
    /// on the next unchanged tick, builds and caches the mask.
    pub fn tick_chunk_view(
        &mut self,
        key: (i32, i32),
        chunk: &Arc<Chunk>,
        facts: &BlockFacts,
        mut candidate: impl FnMut(u32) -> bool,
        from_y: i32,
        max_y: i32,
    ) -> (Sections, &[Option<Rc<RandomTickMask>>]) {
        let cached = self.refresh(key, chunk, &mut |id| {
            facts.get(BlockStateId(id)).random_ticks
        });
        if cached.built != cached.sections.mask {
            let base = cached.sections.base;
            let first = ((from_y - base) >> 4).max(0) as usize;
            let mut mask = cached.sections.mask;
            while let Some(i) = mask.first_from(first) {
                mask.remove(i);
                let min_y = base + i as i32 * 16;
                if min_y >= max_y {
                    break;
                }
                if cached.masks[i].is_none() {
                    if cached.warm.contains(i) {
                        cached.masks[i] = Some(Rc::new(Self::candidate_mask(
                            &chunk.sections[i],
                            &mut candidate,
                        )));
                        cached.built.insert(i);
                    } else {
                        cached.warm.insert(i);
                    }
                }
            }
        }
        (cached.sections, &cached.masks)
    }
    /// The next position `draws` draws in `chunk` that a random tick can do something for
    /// (`ServerLevel.tickChunk`'s section loop, after its precipitation draws), with the state
    /// there; none once every ticking section is done. The draws and the ticks are those of
    /// vanilla, which reads the block at each drawn position: a section's [`RandomTickMask`], built
    /// by [`Self::tick_chunk_view`], only spares the read. The caller ticks the position, then asks
    /// again, as the tick may have changed the chunk.
    pub fn next_hit(
        &mut self,
        draws: &mut ChunkDraws,
        chunk: &Arc<Chunk>,
        facts: &BlockFacts,
        mut candidate: impl FnMut(u32) -> bool,
        ticks: &mut Ticks,
    ) -> Option<(BlockPos, BlockStateId)> {
        let (sections, masks) = self.tick_chunk_view(
            draws.key,
            chunk,
            facts,
            &mut candidate,
            draws.section.unwrap_or(draws.from),
            draws.max_y,
        );
        let (min_x, min_z) = (draws.key.0 * 16, draws.key.1 * 16);
        loop {
            let min_y = match draws.section {
                Some(y) => y,
                None => match sections.from(draws.from) {
                    Some(y) if y < draws.max_y => {
                        draws.section = Some(y);
                        draws.drawn = 0;
                        y
                    }
                    _ => return None,
                },
            };
            // `sections` holds only the chunk's own section indexes (`Self::refresh`).
            let index = ((min_y - chunk.min_y()) >> 4) as usize;
            let blocks = &chunk.sections[index].blocks;
            while draws.drawn < draws.speed {
                let pos = ticks.block_random_pos(min_x, min_y, min_z, 15);
                draws.drawn += 1;
                let at = crate::chunk::index(pos.x, pos.y, pos.z);
                let hit = match masks[index].as_deref() {
                    Some(mask) => mask.may_tick(pos).then(|| BlockStateId(blocks.get(at))),
                    None => {
                        let state = BlockStateId(blocks.get(at));
                        candidate(state.0).then_some(state)
                    }
                };
                if let Some(state) = hit {
                    if draws.drawn >= draws.speed {
                        draws.section = None;
                        draws.from = min_y + 16;
                    }
                    return Some((pos, state));
                }
            }
            draws.section = None;
            draws.from = min_y + 16;
        }
    }
    /// Builds, on the tick's helper threads (`crate::parallel`), the mask of each ticking section
    /// of the chunks `keys` names that has none, from their blocks now (`chunk_of`), so
    /// [`Self::tick_chunk_view`] finds them built instead of deferring them to a second unchanged
    /// tick. A mask only tells the loop which drawn blocks to read: the draws and the ticks are
    /// the same either way, and an edit before the loop reaches a section drops its mask as usual.
    pub fn prepare_masks(
        &mut self,
        keys: &[(i32, i32)],
        chunk_of: impl Fn((i32, i32)) -> Option<Arc<Chunk>>,
        facts: &BlockFacts,
        behaviours: &Behaviours,
    ) {
        let mut todo: Vec<((i32, i32), usize, Arc<Chunk>)> = Vec::new();
        // ORDER-FREE: caller's slice, each key's mask built from its own chunk
        for &key in keys {
            let Some(chunk) = chunk_of(key) else {
                continue;
            };
            let cached = self.refresh(key, &chunk, &mut |id| {
                facts.get(BlockStateId(id)).random_ticks
            });
            for i in cached.sections.mask.iter() {
                if cached.masks.get(i).is_some_and(Option::is_none) {
                    todo.push((key, i, Arc::clone(&chunk)));
                }
            }
        }
        let masks = crate::parallel::phase(
            &RandomTickView {
                facts: behaviours.state_facts(),
            },
            &todo,
            128,
            |view, (_, i, chunk)| {
                Self::candidate_mask(&chunk.sections[*i], |id| {
                    view.facts[id as usize].random_tick_candidate()
                })
            },
        );
        for ((key, i, _), mask) in todo.into_iter().zip(masks) {
            if let Some(cached) = self.existing(&key) {
                cached.masks[i] = Some(Rc::new(mask));
                cached.built.insert(i);
            }
        }
    }
    fn candidate_mask(section: &Section, candidate: impl FnMut(u32) -> bool) -> RandomTickMask {
        let mut bits = [0u64; 64];
        // ServerLevel.tickChunk's per-state eligibility is constant across a
        // section: `candidate_bits` resolves it once per palette entry, not
        // once per block when an edited section rebuilds its mask.
        section.blocks.candidate_bits(&mut bits, candidate);
        RandomTickMask(bits)
    }
    /// The chunk's entry index, without touching the map when it is the one
    /// the last call returned.
    fn entry_index(&mut self, key: (i32, i32)) -> usize {
        if let Some((last, index)) = self.last
            && last == key
            && self.entries[index].is_some()
        {
            return index;
        }
        let index = match self.keys.get(&key) {
            Some(&index) => index,
            None => {
                let index = self.free.pop().unwrap_or_else(|| {
                    self.entries.push(None);
                    self.entries.len() - 1
                });
                self.entries[index] = Some(Cached::default());
                self.keys.insert(key, index);
                index
            }
        };
        self.last = Some((key, index));
        index
    }
    fn cached(&mut self, key: (i32, i32)) -> &mut Cached {
        let index = self.entry_index(key);
        self.entries[index].as_mut().unwrap()
    }
    fn existing(&mut self, key: &(i32, i32)) -> Option<&mut Cached> {
        let index = *self.keys.get(key)?;
        self.entries[index].as_mut()
    }
    fn refresh<'a>(
        &'a mut self,
        key: (i32, i32),
        chunk: &Arc<Chunk>,
        ticks: &mut impl FnMut(u32) -> bool,
    ) -> &'a mut Cached {
        let cached = self.cached(key);
        if cached.chunk.as_ptr() != Arc::as_ptr(chunk) {
            if cached.read.len() != chunk.sections.len() || cached.sections.base != chunk.min_y() {
                cached.read = chunk.sections.iter().map(|_| Weak::new()).collect();
                cached.masks = vec![None; chunk.sections.len()];
                cached.warm = SectionMask::EMPTY;
                cached.built = SectionMask::EMPTY;
                cached.sections = Sections {
                    mask: SectionMask::EMPTY,
                    base: chunk.min_y(),
                };
            }
            for (i, (section, read)) in chunk.sections.iter().zip(&mut cached.read).enumerate() {
                if read.as_ptr() == Arc::as_ptr(section) {
                    continue;
                }
                // `isRandomlyTicking`: the blocks themselves, not the palette,
                // which keeps the states no block uses any more.
                cached.masks[i] = None;
                cached.warm.remove(i);
                cached.built.remove(i);
                if section.blocks.has(&mut *ticks) {
                    cached.sections.mask.insert(i);
                } else {
                    cached.sections.mask.remove(i);
                }
                *read = Arc::downgrade(section);
            }
            cached.chunk = Arc::downgrade(chunk);
        }
        cached
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::SECTIONS;
    use crate::chunk::Section;

    #[test]
    fn palette_masks_preserve_positions_and_rng() {
        use sunrise_core::position::BlockPos;
        use sunrise_world::level::Ticks;

        // Alternating states defeat the old mask builder's consecutive-state
        // shortcut. Include single, list palettes at four, five and eight
        // bits (five bits leave the last storage word partial) and global.
        for distinct in [1, 2, 3, 16, 17, 256, 300] {
            let states = std::array::from_fn::<_, 4096, _>(|i| (i % distinct) as u32);
            let mut section = Section {
                blocks: Section::from_blocks(&states),
                ..Default::default()
            };
            // An unused palette entry. A 256-state list palette stays at eight
            // bits only because a 257th state would promote it to global.
            if (2..256).contains(&distinct) {
                section.set(0, 999);
                section.set(0, states[0]);
            }
            let candidate = |id| id % 3 == 0;
            let reference = RandomTickMask::of(&states, candidate);
            let mut calls = 0;
            let optimized = RandomTickSections::candidate_mask(&section, |id| {
                calls += 1;
                candidate(id)
            });
            assert_eq!(reference, optimized);
            if distinct == 2 {
                assert_eq!(calls, 3); // two live states and one stale palette entry
            }
            let (mut before, mut after) = (Ticks::new(12345), Ticks::new(12345));
            let mut expected = Vec::new();
            let mut actual = Vec::new();
            // Non-ticking sections consume no draws; each ticking section
            // gets three, even if none hits a candidate.
            for (y, ticking) in [(-64, false), (-48, true), (-32, false), (16, true)] {
                if !ticking {
                    continue;
                }
                for _ in 0..3 {
                    let p = before.block_random_pos(-32, y, 48, 15);
                    if reference.may_tick(p) {
                        expected.push(p);
                    }
                    let p = after.block_random_pos(-32, y, 48, 15);
                    if optimized.may_tick(p) {
                        actual.push(p);
                    }
                }
            }
            assert_eq!(expected, actual);
            assert_eq!(before.random_tick_value, after.random_tick_value);
            // Independent wrapping i32 LCG oracle, including coordinate bits.
            let mut value = 12345u32;
            let mut oracle = Vec::new();
            for y in [-48, 16] {
                for _ in 0..3 {
                    value = value.wrapping_mul(3).wrapping_add(1_013_904_223);
                    let p = BlockPos::new(
                        -32 + ((value >> 2) & 15) as i32,
                        y + ((value >> 18) & 15) as i32,
                        48 + ((value >> 10) & 15) as i32,
                    );
                    let i = ((p.y & 15) << 8 | (p.z & 15) << 4 | (p.x & 15)) as usize;
                    if candidate(states[i]) {
                        oracle.push(p);
                    }
                }
            }
            assert_eq!(actual, oracle);
            assert_eq!(after.random_tick_value as u32, value);
        }
    }

    #[test]
    fn a_single_value_section_is_all_or_nothing() {
        let section = Section {
            blocks: Section::from_blocks(&[7; 4096]),
            ..Default::default()
        };
        for answer in [false, true] {
            let mut calls = 0;
            let mask = RandomTickSections::candidate_mask(&section, |id| {
                assert_eq!(id, 7);
                calls += 1;
                answer
            });
            assert_eq!(calls, 1);
            assert_eq!(
                mask,
                RandomTickMask(if answer { [u64::MAX; 64] } else { [0; 64] })
            );
        }
    }

    #[test]
    fn a_tall_chunk_ticks_its_sections_near_the_top() {
        let layout = crate::chunk::ColumnLayout::new(-64, 2096).unwrap();
        let mut cache = RandomTickSections::default();
        let mut chunk = Arc::new(Chunk::with_layout(0, 0, layout));
        Arc::make_mut(&mut chunk).set(0, 2020, 0, 1);
        Arc::make_mut(&mut chunk).set(0, 100, 0, 1);
        let sections = cache.get_with((0, 0), &chunk, |id| id == 1);
        assert_eq!(sections.collect::<Vec<_>>(), [96, 2016]);
        assert_eq!(sections.from(200), Some(2016));
        // A vanilla chunk at the same key is read again.
        let short = Arc::new(Chunk::empty(0, 0));
        assert_eq!(cache.get_with((0, 0), &short, |id| id == 1).len(), 0);
    }
    #[test]
    fn edits_replacements_compaction_and_reload() {
        let mut cache = RandomTickSections::default();
        let mut chunk = Arc::new(Chunk::empty(0, 0));
        assert_eq!(cache.get_with((0, 0), &chunk, |id| id == 1).len(), 0);
        cache.get_with((0, 0), &chunk, |_| panic!("unchanged chunk rescanned"));
        let worker = chunk.clone();
        Arc::make_mut(&mut chunk).set(0, MIN_Y, 0, 1);
        assert_eq!(
            cache
                .get_with((0, 0), &chunk, |id| id == 1)
                .collect::<Vec<_>>(),
            [MIN_Y]
        );
        assert_eq!(worker.get(0, MIN_Y, 0), 0);
        // Once the last ticking block is gone the section stops ticking, as
        // vanilla's count drops to zero, though its palette still lists it.
        Arc::make_mut(&mut chunk).set(0, MIN_Y, 0, 0);
        assert!(chunk.sections[0].blocks.maybe_has(|id| id == 1));
        assert_eq!(cache.get_with((0, 0), &chunk, |id| id == 1).len(), 0);
        // Only the edited section is read again (its palette: air, then 1).
        Arc::make_mut(&mut chunk).set(0, MIN_Y + 16, 0, 1);
        let mut asked = Vec::new();
        let sections = cache.get_with((0, 0), &chunk, |id| {
            asked.push(id);
            id == 1
        });
        assert_eq!(
            (sections.collect::<Vec<_>>(), asked),
            (vec![MIN_Y + 16], vec![0, 1])
        );
        Arc::make_mut(&mut chunk).set(0, MIN_Y + 16, 0, 0);
        Arc::make_mut(&mut Arc::make_mut(&mut chunk).sections[1]).compact();
        assert_eq!(cache.get_with((0, 0), &chunk, |id| id == 1).len(), 0);
        Arc::make_mut(&mut chunk).sections[SECTIONS - 1] = Arc::new(Section::default());
        cache.clear(); // resource reload, with changed facts for the same state IDs
        assert_eq!(cache.get_with((0, 0), &chunk, |id| id == 0).len(), SECTIONS);
        // The chunk unloads: another chunk reuses its slot, and the removed
        // key, when it comes back, is read from its own sections again.
        cache.remove(&(0, 0));
        let other = Arc::new(Chunk::empty(1, 1));
        assert_eq!(cache.get_with((1, 1), &other, |id| id == 1).len(), 0);
        let mut returning = Arc::new(Chunk::empty(0, 0));
        Arc::make_mut(&mut returning).set(0, MIN_Y + 32, 0, 1);
        assert_eq!(
            cache
                .get_with((0, 0), &returning, |id| id == 1)
                .collect::<Vec<_>>(),
            [MIN_Y + 32]
        );
    }

    #[test]
    fn replacement_at_same_coordinates_and_early_snapshot() {
        let mut cache = RandomTickSections::default();
        let mut chunk = Arc::new(Chunk::empty(-2, 3));
        let before_scheduled = cache.get_with((-2, 3), &chunk, |id| id == 1);
        Arc::make_mut(&mut chunk).set(0, MIN_Y + 16, 0, 1);
        assert_eq!(before_scheduled.len(), 0);
        assert_eq!(
            cache
                .get_with((-2, 3), &chunk, |id| id == 1)
                .collect::<Vec<_>>(),
            [MIN_Y + 16]
        );
        let weak = Arc::downgrade(&chunk);
        drop(chunk);
        assert!(weak.upgrade().is_none()); // cache does not retain unloaded block data
        let replacement = Arc::new(Chunk::empty(-2, 3));
        assert_eq!(cache.get_with((-2, 3), &replacement, |id| id == 1).len(), 0);
    }

    #[test]
    fn global_palette_and_ascending_order() {
        let mut chunk = Chunk::empty(0, 0);
        for i in [0, 9, SECTIONS - 1] {
            Arc::make_mut(&mut chunk.sections[i]).blocks =
                Section::from_blocks(&std::array::from_fn(|j| (j % 300) as u32));
        }
        let chunk = Arc::new(chunk);
        let mut cache = RandomTickSections::default();
        // Global palettes: the states the blocks hold, not the whole ID range.
        assert_eq!(cache.get_with((0, 0), &chunk, |id| id == 40000).len(), 0);
        cache.clear();
        assert_eq!(
            cache
                .get_with((0, 0), &chunk, |id| id == 299)
                .collect::<Vec<_>>(),
            [MIN_Y, MIN_Y + 9 * 16, MIN_Y + (SECTIONS as i32 - 1) * 16]
        );
        let sections = cache.get_with((0, 0), &chunk, |id| id == 299);
        let top = MIN_Y + (SECTIONS as i32 - 1) * 16;
        let from = |y| sections.from(y);
        assert_eq!(
            [
                from(MIN_Y - 16),
                from(MIN_Y),
                from(MIN_Y + 16),
                from(MIN_Y + 9 * 16)
            ],
            [
                Some(MIN_Y),
                Some(MIN_Y),
                Some(MIN_Y + 9 * 16),
                Some(MIN_Y + 9 * 16)
            ]
        );
        assert_eq!(
            [from(top), from(top + 16), from(top + 1000)],
            [Some(top), None, None]
        );
    }
}

#[cfg(test)]
mod tick_parity {
    use super::*;
    use crate::chunk::SECTIONS;
    use std::{cell::RefCell, path::PathBuf};
    use sunrise_core::{
        position::{BlockPos, ChunkPos},
        random::{LegacyRandom, LevelRandom, RandomSource},
    };
    use sunrise_world::level::{LevelAccess, LevelEvent, Ticks, data};

    #[derive(Clone)]
    struct Level {
        chunks: FxHashMap<(i32, i32), Arc<Chunk>>,
        random: LevelRandom,
        reads: RefCell<Vec<BlockPos>>,
        events: Vec<LevelEvent>,
        time: i64,
        speed: i32,
    }
    fn resources_root() -> PathBuf {
        std::env::var_os("SUNRISE_RESOURCES")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
                let local = manifest
                    .join("../../.local/sunrise-client")
                    .join(sunrise_core::VANILLA_VERSION);
                if local.join("gameplay-facts.json").exists() {
                    local
                } else {
                    // The branch worktree lives below the main checkout.
                    manifest
                        .join("../../../../.local/sunrise-client")
                        .join(sunrise_core::VANILLA_VERSION)
                }
            })
    }
    impl sunrise_world::level::BlockEntityNeighbors for Level {}
    impl LevelAccess for Level {
        fn block_state(&self, pos: BlockPos) -> BlockStateId {
            self.reads.borrow_mut().push(pos);
            self.chunks
                .get(&(pos.x >> 4, pos.z >> 4))
                .map_or(BlockStateId(0), |c| c.block(pos.x, pos.y, pos.z))
        }
        fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
            let chunk = self.chunks.get_mut(&(pos.x >> 4, pos.z >> 4))?;
            Some(BlockStateId(
                Arc::make_mut(chunk).set(pos.x, pos.y, pos.z, state.0),
            ))
        }
        fn is_loaded(&self, pos: BlockPos) -> bool {
            self.chunks.contains_key(&(pos.x >> 4, pos.z >> 4))
        }
        fn random(&mut self) -> &mut LevelRandom {
            &mut self.random
        }
        fn game_time(&self) -> i64 {
            self.time
        }
        fn game_rules(&self) -> sunrise_world::level::GameRules {
            sunrise_world::level::GameRules {
                random_tick_speed: self.speed,
                ..Default::default()
            }
        }
        fn emit(&mut self, event: LevelEvent) {
            self.events.push(event);
        }
    }

    #[test]
    fn actual_random_ticks_match_a_block_scan() {
        let root = resources_root();
        if !root.join("gameplay-facts.json").exists() {
            eprintln!(
                "skipping resource-backed random-tick parity: {}",
                root.display()
            );
            return;
        }
        let registry = data::load_registry(&root).unwrap();
        let (mut facts, behaviours) = BlockFacts::load_pair(&root, &registry).unwrap();
        let grass = registry.default_state("minecraft:grass_block").unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();
        let chunk = |x| {
            let mut c = Chunk::empty(x, 0);
            c.lit = true;
            // Every sampled block can run real behaviour and change to dirt.
            for i in [4, 7] {
                Arc::make_mut(&mut c.sections[i]).blocks =
                    crate::chunk::Section::from_blocks(&[grass.0; 4096]);
            }
            Arc::new(c)
        };
        let mut original = Level {
            chunks: [
                ((-1, 0), chunk(-1)),
                ((0, 0), chunk(0)),
                ((1, 0), Arc::new(Chunk::empty(1, 0))),
            ]
            .into_iter()
            .collect(),
            random: LevelRandom::for_level(LegacyRandom::new(42)),
            reads: RefCell::default(),
            events: Vec::new(),
            time: 0,
            speed: 3,
        };
        // More than 128 ticking sections: prepare_masks must exercise its
        // helper path when SUNRISE_PARALLEL_TICK is enabled, not just defer work.
        for x in 2..=65 {
            original.chunks.insert((x, 0), chunk(x));
        }
        Arc::make_mut(original.chunks.get_mut(&(1, 0)).unwrap()).lit = true; // precipitation-only chunk
        let mut cached = original.clone();
        // The production loop (`next_hit`): the masks of its sections are built from the
        // second unchanged tick on, so it reads only the drawn blocks that can tick.
        let mut deferred = original.clone();
        // The production loop again, its masks built ahead of each tick (`prepare_masks`).
        let mut prepared = original.clone();
        let mut prep_cache = RandomTickSections::default();
        let mut d = Ticks::new(12345);
        let mut cache = RandomTickSections::default();
        let mut deferred_cache = RandomTickSections::default();
        let (mut a, mut b, mut c) = (Ticks::new(12345), Ticks::new(12345), Ticks::new(12345));
        for x in -1..=65 {
            a.add_empty_chunk(ChunkPos::new(x, 0)).unwrap();
            b.add_empty_chunk(ChunkPos::new(x, 0)).unwrap();
            c.add_empty_chunk(ChunkPos::new(x, 0)).unwrap();
            d.add_empty_chunk(ChunkPos::new(x, 0)).unwrap();
        }
        for step in 0..128 {
            for level in [&mut original, &mut cached, &mut deferred, &mut prepared] {
                level.time = step;
                level.speed = [0, 1, 3, 9][step as usize % 4];
                level.reads.borrow_mut().clear();
                level.events.clear();
                match step {
                    4 => {
                        // The large fixture has exercised every tick speed and
                        // helper-mask invalidation; keep the remaining edit,
                        // unload and reload cases small as before.
                        level.chunks.retain(|&(x, _), _| x <= 1);
                    }
                    12 => {
                        level.chunks.remove(&(-1, 0));
                    }
                    13 => {
                        level.chunks.insert((-1, 0), chunk(-1));
                    }
                    30 => {
                        Arc::make_mut(level.chunks.get_mut(&(0, 0)).unwrap()).sections[7] =
                            Arc::new(crate::chunk::Section::default());
                    }
                    40 | 41 => {
                        Arc::make_mut(level.chunks.get_mut(&(0, 0)).unwrap()).lit = step == 41;
                    }
                    70 => {
                        // Every block of a ticking section replaced: its
                        // palette still lists grass, but nothing ticks there.
                        let c = Arc::make_mut(level.chunks.get_mut(&(-1, 0)).unwrap());
                        for i in 0..4096 {
                            c.set(i & 15, MIN_Y + 4 * 16 + (i >> 8), i >> 4 & 15, stone.0);
                        }
                        assert!(c.sections[4].blocks.maybe_has(|id| id == grass.0));
                    }
                    _ => {}
                }
            }
            if step == 12 {
                cache.remove(&(-1, 0));
                deferred_cache.remove(&(-1, 0));
                prep_cache.remove(&(-1, 0));
            }
            if step == 50 || step == 60 {
                facts.states[grass.0 as usize].random_ticks = step == 60;
                cache.clear();
                deferred_cache.clear();
                prep_cache.clear();
            }
            // A write between ticks.
            if step == 20 {
                for level in [&mut original, &mut cached, &mut deferred, &mut prepared] {
                    level.set_raw(BlockPos::new(0, MIN_Y + 16, 0), grass);
                }
            }
            let lit = |level: &Level| {
                let mut keys: Vec<_> = level
                    .chunks
                    .iter()
                    .filter(|(_, c)| c.lit)
                    .map(|(&key, _)| key)
                    .collect();
                keys.sort();
                keys
            };
            let random = |id| facts.get(BlockStateId(id)).random_ticks;
            for (x, z) in lit(&original) {
                // Vanilla's rule, asked as each section is reached: any of its
                // 4,096 blocks ticks randomly.
                let reference = |level: &mut Level, from: i32| {
                    let chunk = &level.chunks[&(x, z)];
                    (from..MIN_Y + SECTIONS as i32 * 16)
                        .step_by(16)
                        .find(|&min_y| {
                            (0..16).any(|y| {
                                (0..16).any(|z| (0..16).any(|x| random(chunk.get(x, min_y + y, z))))
                            })
                        })
                };
                behaviours.tick_chunk_random(&mut original, &mut a, ChunkPos::new(x, z), reference);
            }
            for (x, z) in lit(&cached) {
                let memoized = |level: &mut Level, from| {
                    cache.get((x, z), &level.chunks[&(x, z)], &facts).from(from)
                };
                behaviours.tick_chunk_random(&mut cached, &mut b, ChunkPos::new(x, z), memoized);
            }
            // `ServerLevel.tickChunk` as the game's tick runs it: `next_hit`, then the tick of
            // the position it found.
            let production = |level: &mut Level,
                              ticks: &mut Ticks,
                              sections: &mut RandomTickSections,
                              (x, z): (i32, i32)| {
                let speed = level.game_rules().random_tick_speed;
                if speed <= 0 {
                    return;
                }
                behaviours.tick_chunk_precipitation(level, ticks, ChunkPos::new(x, z));
                let mut draws = ChunkDraws::new((x, z), speed, level.min_y(), level.max_y());
                loop {
                    let hit = level.chunks.get(&(x, z)).map(|chunk| {
                        sections.next_hit(
                            &mut draws,
                            chunk,
                            &facts,
                            |id| behaviours.random_tick_candidate(BlockStateId(id)),
                            ticks,
                        )
                    });
                    match hit {
                        Some(Some((pos, state))) => {
                            behaviours.random_tick_state(level, ticks, pos, state);
                        }
                        Some(None) => break,
                        None => {
                            while let Some(pos) = draws.owed(ticks) {
                                behaviours.random_tick(level, ticks, pos);
                            }
                            break;
                        }
                    }
                }
            };
            for (x, z) in lit(&deferred) {
                production(&mut deferred, &mut c, &mut deferred_cache, (x, z));
            }
            let keys = lit(&prepared);
            prep_cache.prepare_masks(
                &keys,
                |key| prepared.chunks.get(&key).cloned(),
                &facts,
                &behaviours,
            );
            for &(x, z) in &keys {
                // Every ticking section's mask is there before the tick asks.
                let now = prepared.chunks[&(x, z)].clone();
                let (mut sections, masks) = prep_cache.tick_chunk_view(
                    (x, z),
                    &now,
                    &facts,
                    |_| unreachable!("built ahead"),
                    MIN_Y,
                    i32::MAX,
                );
                assert!(sections.all(|y| masks[((y - MIN_Y) >> 4) as usize].is_some()));
            }
            for (x, z) in keys {
                production(&mut prepared, &mut d, &mut prep_cache, (x, z));
            }
            assert_eq!(
                original.events, prepared.events,
                "prepared events at tick {step}"
            );
            assert_eq!(
                a.random_tick_value, d.random_tick_value,
                "prepared position RNG at tick {step}"
            );
            assert_eq!(
                original.random.clone().next_long(),
                prepared.random.next_long(),
                "prepared level RNG at tick {step}"
            );
            assert_eq!(original.reads, cached.reads, "ordered reads at tick {step}");
            assert_eq!(
                original.events, deferred.events,
                "deferred events at tick {step}"
            );
            assert!(deferred.reads.borrow().len() <= original.reads.borrow().len());
            assert_eq!(
                a.random_tick_value, c.random_tick_value,
                "deferred position RNG at tick {step}"
            );
            assert_eq!(
                original.random.clone().next_long(),
                deferred.random.next_long(),
                "deferred level RNG at tick {step}"
            );
            assert_eq!(original.events, cached.events, "events at tick {step}");
            assert_eq!(
                a.random_tick_value, b.random_tick_value,
                "position RNG at tick {step}"
            );
            assert_eq!(
                original.random.next_long(),
                cached.random.next_long(),
                "level RNG at tick {step}"
            );
        }
        let dirt = registry.default_state("minecraft:dirt").unwrap();
        assert!(
            original
                .chunks
                .values()
                .any(|c| c.sections[4].blocks.maybe_has(|id| id == dirt.0))
        );
        for (key, c) in &original.chunks {
            for (s, t) in c.sections.iter().zip(&cached.chunks[key].sections) {
                assert_eq!(s.blocks, t.blocks);
            }
            for (s, t) in c.sections.iter().zip(&deferred.chunks[key].sections) {
                assert_eq!(s.blocks, t.blocks);
            }
            for (s, t) in c.sections.iter().zip(&prepared.chunks[key].sections) {
                assert_eq!(s.blocks, t.blocks);
            }
        }
    }

    /// Facts for states a test names itself: every ID reads this one state
    /// (`BlockFacts::get` falls back to air's), so which blocks a mask admits
    /// is the candidate closure's to decide.
    fn uniform_facts(random_ticks: bool) -> BlockFacts {
        use crate::blocks::{Fluid, RenderShape, StateFacts};
        use mod_api::{BlockSoundType, BlockSoundTypeIdentity, SoundEventKey};
        let text = |s: &str| -> Arc<str> { s.into() };
        let sound = SoundEventKey::parse("").unwrap();
        BlockFacts {
            states: vec![StateFacts {
                name: text("test:state"),
                emission: 0,
                dynamic_light: false,
                dampening: 0,
                skylight_down: true,
                shape_occlusion: false,
                can_occlude: true,
                solid_render: true,
                hardness: 1.0,
                requires_tool: false,
                replaceable: false,
                random_ticks,
                block_entity: false,
                render_shape: RenderShape::Model,
                destroy_overlay: true,
                spawn_terrain_particles: true,
                full_collision: true,
                friction: 0.6,
                explosion_resistance: 1.0,
                item: text("test:state"),
                class_bits: Default::default(),
                pick_item: text("test:state"),
                sounds: BlockSoundType {
                    identity: BlockSoundTypeIdentity::Other,
                    volume: 1.0,
                    pitch: 1.0,
                    break_sound: sound.clone(),
                    step: sound.clone(),
                    place: sound.clone(),
                    hit: sound.clone(),
                    fall: sound,
                },
                fluid: Fluid::None,
                fluid_level: 0,
                fluid_falling: false,
                waterlogged: false,
                random_offset: false,
                offset_limits: None,
                outline_offset: false,
                legacy_solid: true,
                sturdy_full: 0,
                classes: Arc::from([]),
                outline: Arc::from([]),
                outline_edges: Arc::from([]),
                map_color: 0,
            }],
            air: BlockStateId(0),
            woods: Default::default(),
            sign_texts: Default::default(),
        }
    }

    /// Every position of the section starting at `min_y` that `mask` admits.
    fn admitted(mask: &RandomTickMask, min_y: i32) -> Vec<BlockPos> {
        let mut out = Vec::new();
        for y in 0..16 {
            for z in 0..16 {
                for x in 0..16 {
                    let pos = BlockPos::new(x, min_y + y, z);
                    if mask.may_tick(pos) {
                        out.push(pos);
                    }
                }
            }
        }
        out
    }

    /// The mask of section `index` as the random tick loop finds it: `tick_chunk_view` builds it
    /// when it meets the section unchanged a second time.
    fn built_mask(
        cache: &mut RandomTickSections,
        chunk: &Arc<Chunk>,
        facts: &BlockFacts,
        candidate: impl Fn(u32) -> bool + Copy,
        index: usize,
    ) -> Rc<RandomTickMask> {
        for _ in 0..2 {
            cache.tick_chunk_view((0, 0), chunk, facts, candidate, MIN_Y, i32::MAX);
        }
        let (_, masks) = cache.tick_chunk_view((0, 0), chunk, facts, candidate, MIN_Y, i32::MAX);
        masks[index].clone().expect("built on the second tick")
    }

    #[test]
    fn an_edit_between_ticks_rebuilds_its_mask_and_shared_masks_stay() {
        const GRASS: u32 = 1;
        const STONE: u32 = 2;
        let facts = uniform_facts(true);
        let candidate = |id| id == GRASS;
        let all_grass = crate::chunk::Section::from_blocks(&[GRASS; 4096]);
        let mut chunk = Chunk::empty(0, 0);
        Arc::make_mut(&mut chunk.sections[0]).blocks = all_grass.clone();
        let mut chunk = Arc::new(chunk);
        let mut cache = RandomTickSections::default();
        let mask = built_mask(&mut cache, &chunk, &facts, candidate, 0);
        let full = admitted(&mask, MIN_Y);
        assert_eq!(full.len(), 4096);
        let kept = mask.clone();
        let edited_pos = BlockPos::new(0, MIN_Y + 5, 0);
        // The loop's repeated ask for the same section and chunk is answered
        // with a mask that admits the same positions.
        let repeated = built_mask(&mut cache, &chunk, &facts, candidate, 0);
        assert_eq!(admitted(&repeated, MIN_Y), full);
        // An edit replaces the section's Arc; its mask is read again and no
        // longer admits the edited block, with every other position unchanged.
        Arc::make_mut(&mut chunk).set(0, MIN_Y + 5, 0, STONE);
        let edited = built_mask(&mut cache, &chunk, &facts, candidate, 0);
        assert!(!edited.may_tick(edited_pos));
        let mut without_edit = full.clone();
        without_edit.retain(|&pos| pos != edited_pos);
        assert_eq!(admitted(&edited, MIN_Y), without_edit);
        // The mask handed to the loop before the rebuild still answers for
        // the blocks it was built from.
        assert_eq!(admitted(&kept, MIN_Y), full);
        // Rebuilding another section leaves the first one's mask alone.
        Arc::make_mut(&mut chunk).sections[1] = Arc::new(crate::chunk::Section {
            blocks: all_grass,
            ..Default::default()
        });
        let other = built_mask(&mut cache, &chunk, &facts, candidate, 1);
        assert_eq!(admitted(&other, MIN_Y + 16).len(), 4096);
        assert_eq!(admitted(&kept, MIN_Y), full);
        // Edited back, the rebuilt mask admits every block again.
        Arc::make_mut(&mut chunk).set(0, MIN_Y + 5, 0, GRASS);
        let again = built_mask(&mut cache, &chunk, &facts, candidate, 0);
        assert_eq!(admitted(&again, MIN_Y), full);
    }
}
