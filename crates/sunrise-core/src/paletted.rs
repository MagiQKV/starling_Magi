//! Resident `PalettedContainer` of Java Edition 26.3: single-value, linear and
//! hash-map palettes with vanilla's bit-width thresholds, and the global
//! palette beyond them, over `SimpleBitStorage` words (values never span
//! longs). One container type serves blocks (16^3 entries) and biomes (4^3).
//!
//! Growth follows `PalettedContainer.onResize`: a full palette asks for one
//! more bit, the new configuration is built by re-adding the distinct values
//! in index order, and the value that did not fit is added last. Palettes
//! never shrink while resident; `pack` writes the canonical saved form.

use crate::storage::{locate, mask};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `Strategy.createForBlockStates`: 4096 entries, linear palettes up to 4
    /// bits and hash-map palettes from 5 to 8.
    Blocks,
    /// `Strategy.createForBiomes`: 64 entries, linear palettes up to 3 bits.
    Biomes,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Strategy {
    pub kind: Kind,
    /// `ceillog2` of the registry size: the width of the global palette.
    pub global_bits: u8,
}
/// `getConfigurationForBitCount`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Config {
    Single,
    /// Palette of up to `1 << bits` entries, stored in `bits` bits.
    List(u8),
    Global,
}
impl Strategy {
    pub const fn blocks(global_bits: u8) -> Self {
        Self {
            kind: Kind::Blocks,
            global_bits,
        }
    }
    pub const fn biomes(global_bits: u8) -> Self {
        Self {
            kind: Kind::Biomes,
            global_bits,
        }
    }
    pub const fn entries(self) -> usize {
        match self.kind {
            Kind::Blocks => 4096,
            Kind::Biomes => 64,
        }
    }
    fn config(self, bits: u8) -> Config {
        match (self.kind, bits) {
            (_, 0) => Config::Single,
            (Kind::Blocks, 1..=4) => Config::List(4),
            (Kind::Blocks, 5..=8) => Config::List(bits),
            (Kind::Biomes, 1..=3) => Config::List(bits),
            _ => Config::Global,
        }
    }
    /// Whether a container written with leading byte `bits` lists its palette
    /// (all but the global one).
    pub fn wire_has_palette(self, bits: u8) -> bool {
        self.config(bits) != Config::Global
    }
    /// Bits of the storage a configuration keeps in memory.
    fn storage_bits(self, config: Config) -> u8 {
        match config {
            Config::Single => 0,
            Config::List(bits) => bits,
            Config::Global => self.global_bits,
        }
    }
}
/// `Mth.ceillog2`.
pub fn ceil_log2(n: usize) -> u8 {
    if n <= 1 {
        0
    } else {
        (usize::BITS - (n - 1).leading_zeros()) as u8
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteError {
    /// A palette bigger than its configuration allows, or empty.
    BadPalette { len: usize },
    /// Storage with the wrong number of longs.
    BadStorage { expected: usize, actual: usize },
    /// A stored index past the palette.
    BadIndex { index: u32, palette: usize },
    /// The declared bit count does not match the palette.
    BadBits { declared: u8, expected: u8 },
}
impl std::fmt::Display for PaletteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for PaletteError {}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Palette {
    Single(u32),
    /// Linear and hash-map palettes alike: ids in insertion order.
    List(Vec<u32>),
    Global,
}
/// Words of `bits`-wide values: `entries.div_ceil(64 / bits)`.
pub fn storage_len(bits: u8, entries: usize) -> usize {
    if bits == 0 {
        0
    } else {
        entries.div_ceil(64 / usize::from(bits))
    }
}
fn read(words: &[u64], bits: u8, i: usize) -> u32 {
    let (word, shift) = locate(bits, i);
    ((words[word] >> shift) & mask(bits)) as u32
}
fn write(words: &mut [u64], bits: u8, i: usize, value: u32) {
    let (word, shift) = locate(bits, i);
    words[word] = (words[word] & !(mask(bits) << shift)) | (u64::from(value) << shift);
}
/// `word + add`, bit by bit: which bits carried out of their position. The
/// carry out of bit `i` is `a & b | (a | b) & !sum` for `sum = a + b`.
#[inline]
fn carry_out(word: u64, add: u64, sum: u64) -> u64 {
    (word & add) | ((word | add) & !sum)
}
/// The first of `count` `bits`-wide fields of `word` that is `len` or more.
fn first_bad(word: u64, count: usize, bits: usize, len: usize) -> PaletteError {
    for slot in 0..count {
        let index = ((word >> (slot * bits)) & ((1 << bits) - 1)) as u32;
        if index as usize >= len {
            return PaletteError::BadIndex {
                index,
                palette: len,
            };
        }
    }
    unreachable!("check_indices found no field past the palette")
}
/// Entries of the largest strategy (a block section).
const MAX_ENTRIES: usize = Strategy::blocks(0).entries();
/// The low `bits` bits set, for `bits` in `0..=64`.
fn mask_of(bits: usize) -> u64 {
    if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    }
}
/// Values below this are looked up in a table indexed by value once a
/// palette outgrows the scan: every block state and biome id of 26.3.
const DENSE_VALUES: u32 = 1 << 16;
thread_local! {
    /// `palette_ids`' table: 1 + the id of each value seen, 0 for the others.
    /// Only the entries of the palette being built are set, and they are
    /// cleared again before it returns.
    static DENSE_IDS: std::cell::RefCell<Vec<u32>> = const { std::cell::RefCell::new(Vec::new()) };
}
/// The distinct `values` in first-occurrence order and each value's index in
/// them. A run of one value (most of a section) is matched once, a scan finds
/// up to 16 distinct values faster than any lookup, and past that a table
/// indexed by value finds them without hashing.
fn palette_ids(values: &[u32]) -> (Vec<u32>, Vec<u32>) {
    let mut palette: Vec<u32> = Vec::new();
    let mut ids = Vec::with_capacity(values.len());
    let mut last: Option<(u32, u32)> = None;
    let mut rest = values;
    while let Some((&value, tail)) = rest.split_first() {
        let id = match last {
            Some((v, id)) if v == value => id,
            _ if palette.len() > 16 => break,
            _ => match palette.iter().position(|&v| v == value) {
                Some(id) => id as u32,
                None => {
                    palette.push(value);
                    palette.len() as u32 - 1
                }
            },
        };
        last = Some((value, id));
        ids.push(id);
        rest = tail;
    }
    if rest.is_empty() {
        return (palette, ids);
    }
    if palette.iter().chain(rest).all(|&v| v < DENSE_VALUES) {
        DENSE_IDS.with(|table| {
            let mut table = table.borrow_mut();
            for (id, &v) in palette.iter().enumerate() {
                let v = v as usize;
                if table.len() <= v {
                    table.resize(v + 1, 0);
                }
                table[v] = id as u32 + 1;
            }
            for &value in rest {
                let v = value as usize;
                if table.len() <= v {
                    table.resize(v + 1, 0);
                }
                let id = match table[v] {
                    0 => {
                        palette.push(value);
                        table[v] = palette.len() as u32;
                        palette.len() as u32 - 1
                    }
                    slot => slot - 1,
                };
                ids.push(id);
            }
            for &v in &palette {
                table[v as usize] = 0;
            }
        });
    } else {
        let mut lookup: crate::fast_hash::FxHashMap<u32, u32> = palette // LOOKUP
            .iter()
            .enumerate()
            .map(|(i, &v)| (v, i as u32))
            .collect();
        for &value in rest {
            let id = *lookup.entry(value).or_insert_with(|| {
                palette.push(value);
                palette.len() as u32 - 1
            });
            ids.push(id);
        }
    }
    (palette, ids)
}
/// Words holding `ids` in `bits`-wide slots.
fn pack_words(bits: u8, entries: usize, ids: impl Iterator<Item = u32>) -> Vec<u64> {
    let mut words = vec![0u64; storage_len(bits, entries)];
    for (i, id) in ids.enumerate() {
        write(&mut words, bits, i, id);
    }
    words
}
/// The saved form: distinct values in index order, and the packed indices
/// when there is more than one value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packed {
    pub palette: Vec<u32>,
    /// Bits per index in `data` (0 when `data` is absent).
    pub bits: u8,
    pub data: Option<Vec<u64>>,
}

#[derive(Clone, Debug)]
pub struct PalettedContainer {
    strategy: Strategy,
    bits: u8,
    palette: Palette,
    words: Vec<u64>,
}
impl PalettedContainer {
    /// `new PalettedContainer(initialValue, strategy)`.
    pub fn new(strategy: Strategy, value: u32) -> Self {
        Self {
            strategy,
            bits: 0,
            palette: Palette::Single(value),
            words: Vec::new(),
        }
    }
    pub fn strategy(&self) -> Strategy {
        self.strategy
    }
    /// Bits per stored index (`BitStorage.getBits`).
    pub fn bits(&self) -> u8 {
        self.bits
    }
    /// What the stored ids stand for — the values of the list palette, `None`
    /// for a single value (`uniform()`) and for the global palette, whose
    /// stored ids are the values.
    pub fn palette(&self) -> Option<&[u32]> {
        match &self.palette {
            Palette::List(list) => Some(list),
            _ => None,
        }
    }
    /// Entries in the palette (the global palette reports its bit capacity).
    #[inline]
    pub fn palette_len(&self) -> usize {
        match &self.palette {
            Palette::Single(_) => 1,
            Palette::List(list) => list.len(),
            Palette::Global => 1 << self.bits.min(31),
        }
    }
    #[inline]
    pub fn is_global(&self) -> bool {
        matches!(self.palette, Palette::Global)
    }
    /// The palette's values, among which is every stored value; None for the
    /// global palette, which stores values directly.
    pub fn palette_values(&self) -> Option<&[u32]> {
        match &self.palette {
            Palette::Single(value) => Some(std::slice::from_ref(value)),
            Palette::List(list) => Some(list),
            Palette::Global => None,
        }
    }
    #[inline(always)]
    fn raw(&self, i: usize) -> usize {
        let (word, shift) = locate(self.bits, i);
        ((self.words[word] >> shift) & mask(self.bits)) as usize
    }
    #[inline(always)]
    pub fn get(&self, i: usize) -> u32 {
        if let Palette::Single(value) = self.palette {
            return value;
        }
        let raw = self.raw(i);
        match &self.palette {
            Palette::List(list) => list[raw],
            Palette::Global => raw as u32,
            Palette::Single(value) => *value,
        }
    }
    /// `get` of the entries `start..start + out.len()`, the palette matched once.
    #[inline]
    pub fn get_run(&self, start: usize, out: &mut [u32]) {
        if out.len() == 2 && !matches!(self.palette, Palette::Single(_)) {
            let bits = u32::from(self.bits);
            let (word_idx, shift) = locate(self.bits, start);
            if shift + bits * 2 <= 64 {
                let word = self.words[word_idx] >> shift;
                let mask = mask(self.bits);
                let a = (word & mask) as usize;
                let b = ((word >> bits) & mask) as usize;
                match &self.palette {
                    Palette::List(list) => {
                        out[0] = list[a];
                        out[1] = list[b];
                    }
                    Palette::Global => {
                        out[0] = a as u32;
                        out[1] = b as u32;
                    }
                    Palette::Single(_) => unreachable!(),
                }
                return;
            }
        }
        match &self.palette {
            Palette::Single(value) => out.fill(*value),
            Palette::List(list) => {
                for (k, cell) in out.iter_mut().enumerate() {
                    *cell = list[self.raw(start + k)];
                }
            }
            Palette::Global => {
                for (k, cell) in out.iter_mut().enumerate() {
                    *cell = self.raw(start + k) as u32;
                }
            }
        }
    }
    /// The value when every entry is equal, without the palette having to be
    /// minimal.
    pub fn uniform(&self) -> Option<u32> {
        match &self.palette {
            Palette::Single(value) => Some(*value),
            Palette::List(list) if list.len() == 1 => Some(list[0]),
            Palette::Global => self.all_equal(self.get(0)).then(|| self.get(0)),
            Palette::List(list) => {
                let first = list[self.raw(0)];
                self.all_equal(first).then_some(first)
            }
        }
    }
    /// Whether `other` is stored the same way (bits, palette and words): then
    /// it holds the same values, found without unpacking either. (Containers
    /// stored differently can still hold the same values.)
    pub fn same_storage(&self, other: &Self) -> bool {
        self.bits == other.bits && self.palette == other.palette && self.words == other.words
    }
    /// Whether all entries equal `value`.
    pub fn is_uniform(&self, value: u32) -> bool {
        match &self.palette {
            Palette::Single(v) => *v == value,
            Palette::List(list) => match list.iter().position(|&v| v == value) {
                None => false,
                Some(_) if list.len() == 1 => true,
                Some(_) => self.all_equal(value),
            },
            Palette::Global => self.all_equal(value),
        }
    }
    fn all_equal(&self, value: u32) -> bool {
        let id = match &self.palette {
            Palette::Single(v) => return *v == value,
            Palette::List(list) => match list.iter().position(|&v| v == value) {
                Some(id) => id as u64,
                None => return false,
            },
            Palette::Global => u64::from(value),
        };
        let bits = usize::from(self.bits);
        let per = 64 / bits;
        let pattern = (0..per).fold(0u64, |word, slot| word | id << (slot * bits));
        let entries = self.strategy.entries();
        let full = entries / per;
        if self.words[..full].iter().any(|&w| w != pattern) {
            return false;
        }
        let tail = entries - full * per;
        tail == 0 || {
            let used = (1u64 << (tail * bits)) - 1;
            self.words[full] & used == pattern & used
        }
    }
    /// `getAndSet`: stores `value` and returns the previous one.
    pub fn set(&mut self, i: usize, value: u32) -> u32 {
        let id = self.id_for(value);
        match &self.palette {
            Palette::Single(old) => *old,
            Palette::List(list) => {
                let old = read(&self.words, self.bits, i) as usize;
                write(&mut self.words, self.bits, i, id as u32);
                list[old]
            }
            Palette::Global => {
                let old = read(&self.words, self.bits, i);
                write(&mut self.words, self.bits, i, id as u32);
                old
            }
        }
    }
    /// `Palette.idFor`, growing the container when the palette is full.
    fn id_for(&mut self, value: u32) -> usize {
        match &mut self.palette {
            Palette::Single(v) if *v == value => 0,
            Palette::Single(_) => self.resize(1, value),
            Palette::List(list) => {
                if let Some(id) = list.iter().position(|&v| v == value) {
                    id
                } else if list.len() < 1 << self.bits {
                    list.push(value);
                    list.len() - 1
                } else {
                    self.resize(self.bits + 1, value)
                }
            }
            Palette::Global => value as usize,
        }
    }
    /// `PalettedContainer.onResize`: rebuild with the configuration for
    /// `bits`, then add `last` and return its id.
    fn resize(&mut self, bits: u8, last: u32) -> usize {
        let strategy = self.strategy;
        let config = strategy.config(bits);
        let storage_bits = strategy.storage_bits(config);
        let entries = strategy.entries();
        let mut palette = match config {
            Config::Single => Palette::Single(last),
            Config::List(_) => Palette::List(Vec::new()),
            Config::Global => Palette::Global,
        };
        let mut words = vec![0u64; storage_len(storage_bits, entries)];
        let id_in = |palette: &mut Palette, value: u32| -> u32 {
            match palette {
                Palette::Single(_) => 0,
                Palette::List(list) => match list.iter().position(|&v| v == value) {
                    Some(id) => id as u32,
                    None => {
                        list.push(value);
                        list.len() as u32 - 1
                    }
                },
                Palette::Global => value,
            }
        };
        if let Palette::Single(only) = self.palette {
            let id = id_in(&mut palette, only);
            if storage_bits > 0 && id != 0 {
                for i in 0..entries {
                    write(&mut words, storage_bits, i, id);
                }
            }
        } else {
            let (mut last_old, mut new_id) = (u32::MAX, 0);
            for i in 0..entries {
                let old = read(&self.words, self.bits, i);
                if old != last_old {
                    last_old = old;
                    let value = match &self.palette {
                        Palette::List(list) => list[old as usize],
                        _ => old,
                    };
                    new_id = id_in(&mut palette, value);
                }
                if storage_bits > 0 {
                    write(&mut words, storage_bits, i, new_id);
                }
            }
        }
        let id = id_in(&mut palette, last);
        self.palette = palette;
        self.bits = storage_bits;
        self.words = words;
        id as usize
    }
    /// All values in index order.
    pub fn unpack(&self, out: &mut [u32]) {
        assert_eq!(out.len(), self.strategy.entries());
        match &self.palette {
            Palette::Single(value) => out.fill(*value),
            Palette::List(list) => {
                let bits = usize::from(self.bits);
                let per = 64 / bits;
                let m = mask(self.bits);
                for (chunk, &word) in out.chunks_mut(per).zip(&self.words) {
                    for (slot, cell) in chunk.iter_mut().enumerate() {
                        let id = ((word >> (slot * bits)) & m) as usize;
                        *cell = list[id];
                    }
                }
            }
            Palette::Global => {
                let bits = usize::from(self.bits);
                let per = 64 / bits;
                let m = mask(self.bits);
                for (chunk, &word) in out.chunks_mut(per).zip(&self.words) {
                    for (slot, cell) in chunk.iter_mut().enumerate() {
                        *cell = ((word >> (slot * bits)) & m) as u32;
                    }
                }
            }
        }
    }
    /// The stored ids through `map`: `out[i] = map[id of entry i]`, in index
    /// order, the id being a palette id for a list palette and the value
    /// itself for the global one (see `palette`). A single-value palette
    /// stores no ids: `out` is left as it is.
    pub fn unpack_ids_mapped<T: Copy>(&self, out: &mut [T], map: &[T]) {
        assert_eq!(out.len(), self.strategy.entries());
        // Four bits a linear palette's usual width: a whole word of them is a
        // row of 16, and immediate shifts for the compiler to unroll.
        if self.bits == 4 {
            for (row, &word) in out.as_chunks_mut::<16>().0.iter_mut().zip(&self.words) {
                for (x, cell) in row.iter_mut().enumerate() {
                    *cell = map[((word >> (x * 4)) & 0xF) as usize];
                }
            }
            return;
        }
        if self.bits == 0 {
            return;
        }
        let bits = usize::from(self.bits);
        let per = 64 / bits;
        let m = mask(self.bits);
        for (chunk, &word) in out.chunks_mut(per).zip(&self.words) {
            let mut shift = 0;
            for cell in chunk {
                *cell = map[((word >> shift) & m) as usize];
                shift += bits;
            }
        }
    }
    /// One bit per entry in `out`, entry `i` in bit `i` of `out`, from the
    /// stored ids in one pass: `out[i] = candidate(value of entry i)`.
    /// `out.len() * 64` must be the number of entries. A single-value palette
    /// costs one call and fills `out` at once; a list palette resolves
    /// `candidate` once per palette entry and then sets the bits as it reads
    /// the words, without an unpacked copy of the section. Every branch writes
    /// all of `out`, so a reused destination never keeps a bit from an earlier
    /// container.
    #[inline]
    pub fn candidate_bits(&self, out: &mut [u64], mut candidate: impl FnMut(u32) -> bool) {
        let entries = self.strategy.entries();
        assert_eq!(out.len() * 64, entries);
        match &self.palette {
            Palette::Single(value) => {
                out.fill(if candidate(*value) { u64::MAX } else { 0 });
            }
            Palette::List(list) => {
                let mut candidates = [0u8; 256];
                let mut mask64 = 0u64;
                let mut matches = 0usize;
                for (i, &value) in list.iter().enumerate() {
                    if candidate(value) {
                        candidates[i] = 1;
                        if i < 64 {
                            mask64 |= 1u64 << i;
                        }
                        matches += 1;
                    }
                }
                if matches == 0 {
                    out.fill(0);
                    return;
                }
                if matches == list.len() {
                    out.fill(u64::MAX);
                    return;
                }
                if self.bits == 4 {
                    for (dst, group) in out.iter_mut().zip(self.words.as_chunks::<4>().0) {
                        let mut acc = 0u64;
                        for (wi, &w) in group.iter().enumerate() {
                            let mut bits16 = 0u64;
                            let mut x = w;
                            for s in 0..16 {
                                bits16 |= ((mask64 >> (x & 0xF)) & 1) << s;
                                x >>= 4;
                            }
                            acc |= bits16 << (wi * 16);
                        }
                        *dst = acc;
                    }
                    return;
                }
                out.fill(0);
                let bits = usize::from(self.bits);
                let per = 64 / bits;
                let m = mask(self.bits);
                let full_words = entries / per;
                let mut entry = 0usize;
                if bits <= 6 {
                    for &word in &self.words[..full_words] {
                        let mut x = word;
                        let mut word_bits = 0u64;
                        for s in 0..per {
                            word_bits |= ((mask64 >> (x & m)) & 1) << s;
                            x >>= bits;
                        }
                        let dst_idx = entry >> 6;
                        let bit_off = entry & 63;
                        out[dst_idx] |= word_bits << bit_off;
                        if bit_off + per > 64 {
                            out[dst_idx + 1] |= word_bits >> (64 - bit_off);
                        }
                        entry += per;
                    }
                    if entry < entries {
                        let mut x = self.words[full_words];
                        for _ in 0..(entries - entry) {
                            out[entry >> 6] |= ((mask64 >> (x & m)) & 1) << (entry & 63);
                            x >>= bits;
                            entry += 1;
                        }
                    }
                } else {
                    for &word in &self.words[..full_words] {
                        let mut x = word;
                        let mut word_bits = 0u64;
                        for s in 0..per {
                            word_bits |= u64::from(candidates[(x & m) as usize & 255]) << s;
                            x >>= bits;
                        }
                        let dst_idx = entry >> 6;
                        let bit_off = entry & 63;
                        out[dst_idx] |= word_bits << bit_off;
                        if bit_off + per > 64 {
                            out[dst_idx + 1] |= word_bits >> (64 - bit_off);
                        }
                        entry += per;
                    }
                    if entry < entries {
                        let mut x = self.words[full_words];
                        for _ in 0..(entries - entry) {
                            out[entry >> 6] |=
                                u64::from(candidates[(x & m) as usize & 255]) << (entry & 63);
                            x >>= bits;
                            entry += 1;
                        }
                    }
                }
            }
            Palette::Global => {
                out.fill(0);
                let bits = usize::from(self.bits);
                let per = 64 / bits;
                let m = mask(self.bits);
                let mut entry = 0;
                let mut last: Option<(u32, bool)> = None;
                for &word in &self.words {
                    for slot in 0..per.min(entries - entry) {
                        let value = ((word >> (slot * bits)) & m) as u32;
                        let hit = match last {
                            Some((seen, hit)) if seen == value => hit,
                            _ => {
                                let hit = candidate(value);
                                last = Some((value, hit));
                                hit
                            }
                        };
                        if hit {
                            out[entry >> 6] |= 1 << (entry & 63);
                        }
                        entry += 1;
                    }
                }
            }
        }
    }
    /// The palette id of every entry in index order, and the list palette
    /// they index (`get(i)` is `list[ids[i]]`), without looking the values
    /// up; `None` (and `ids` untouched) for a single-value or global palette.
    pub fn unpack_ids(&self, ids: &mut [u16]) -> Option<&[u32]> {
        let Palette::List(list) = &self.palette else {
            return None;
        };
        assert_eq!(ids.len(), self.strategy.entries());
        let bits = usize::from(self.bits);
        let per = 64 / bits;
        let m = mask(self.bits);
        for (chunk, &word) in ids.chunks_mut(per).zip(&self.words) {
            for (slot, cell) in chunk.iter_mut().enumerate() {
                // List palettes stay at a few bits (eight at most for blocks).
                *cell = ((word >> (slot * bits)) & m) as u16;
            }
        }
        Some(list)
    }
    /// A container holding `values` in the smallest configuration for their
    /// distinct count, with palette ids in first-occurrence order, like a
    /// container unpacked from disk.
    pub fn from_values(strategy: Strategy, values: &[u32]) -> Self {
        assert_eq!(values.len(), strategy.entries());
        let (palette, ids) = palette_ids(values);
        Self::build(strategy, palette, &ids)
    }
    /// Adopts distinct `palette` and zero-padded list `words` as stored, or `None` if they are not a valid list.
    pub fn from_list_words(
        strategy: Strategy,
        palette: Vec<u32>,
        bits: u8,
        words: Vec<u64>,
    ) -> Option<Self> {
        match palette.len() {
            0 => return None,
            1 if bits == 0 && words.is_empty() => return Some(Self::new(strategy, palette[0])),
            _ => {}
        }
        if bits == 0
            || strategy.config(bits) != Config::List(bits)
            || palette.len() > 1 << bits
            || words.len() != storage_len(bits, strategy.entries())
        {
            return None;
        }
        let mut sorted = [0u32; 1 << 8];
        let sorted = &mut sorted[..palette.len()];
        sorted.copy_from_slice(&palette);
        sorted.sort_unstable();
        if sorted.windows(2).any(|pair| pair[0] == pair[1]) {
            return None;
        }
        let width = usize::from(bits);
        let per = 64 / width;
        let entries = strategy.entries();
        let full = entries / per;
        let filled = mask_of(per * width);
        let tail = mask_of((entries - full * per) * width);
        let padded = words
            .iter()
            .enumerate()
            .any(|(i, &word)| word & !(if i < full { filled } else { tail }) != 0);
        if padded {
            return None;
        }
        let container = Self {
            strategy,
            bits,
            palette: Palette::List(palette),
            words,
        };
        container.check_indices().ok()?;
        Some(container)
    }
    /// A container over a distinct-value `palette` and an id per entry.
    fn build(strategy: Strategy, palette: Vec<u32>, ids: &[u32]) -> Self {
        let config = strategy.config(ceil_log2(palette.len()));
        match config {
            Config::Single => Self::new(strategy, palette[0]),
            Config::List(bits) => Self {
                strategy,
                bits,
                words: pack_words(bits, ids.len(), ids.iter().copied()),
                palette: Palette::List(palette),
            },
            Config::Global => {
                let bits = strategy.global_bits;
                Self {
                    strategy,
                    bits,
                    words: pack_words(bits, ids.len(), ids.iter().map(|&id| palette[id as usize])),
                    palette: Palette::Global,
                }
            }
        }
    }
    /// `PalettedContainer.read`: the container as sent on the wire. `bits` is
    /// the leading byte, `palette` the VarInt entries (a single one for
    /// `bits == 0`, none for the global palette) and `words` the longs.
    pub fn from_wire(
        strategy: Strategy,
        bits: u8,
        palette: Vec<u32>,
        words: Vec<u64>,
    ) -> Result<Self, PaletteError> {
        let config = strategy.config(bits);
        let storage_bits = strategy.storage_bits(config);
        let expected = storage_len(storage_bits, strategy.entries());
        if words.len() != expected {
            return Err(PaletteError::BadStorage {
                expected,
                actual: words.len(),
            });
        }
        match config {
            Config::Single => {
                if palette.len() != 1 {
                    return Err(PaletteError::BadPalette { len: palette.len() });
                }
                Ok(Self::new(strategy, palette[0]))
            }
            Config::List(bits) => {
                if palette.is_empty() || palette.len() > 1 << bits {
                    return Err(PaletteError::BadPalette { len: palette.len() });
                }
                let container = Self {
                    strategy,
                    bits,
                    palette: Palette::List(palette),
                    words,
                };
                container.check_indices()?;
                Ok(container)
            }
            Config::Global => Ok(Self {
                strategy,
                bits: storage_bits,
                palette: Palette::Global,
                words,
            }),
        }
    }
    /// Rejects a stored index at or past the palette: the same inputs are
    /// accepted as an entry-by-entry scan accepts, and the same first offending
    /// entry is named. One whole word is checked at once: adding `2^bits - len`
    /// to a word lifts every field by that much, so a field carries out of its
    /// own bits exactly when its index is past the palette. A carry out of a
    /// field that a previous field's carry reached adds one more, so such a
    /// field can only look bad where a genuinely bad field precedes it in the
    /// same word; the word is then rescanned entry by entry for the error.
    fn check_indices(&self) -> Result<(), PaletteError> {
        let Palette::List(list) = &self.palette else {
            return Ok(());
        };
        let len = list.len();
        debug_assert!(len >= 1);
        debug_assert_eq!(
            self.words.len(),
            storage_len(self.bits, self.strategy.entries())
        );
        let bits = usize::from(self.bits);
        if len == 1 << bits {
            // Every field is a palette entry.
            return Ok(());
        }
        let per = 64 / bits;
        let entries = self.strategy.entries();
        // One in the low bit of each field of a word, the field's top bit, and
        // the bias that overflows a field whose index is `len` or more.
        let ones = (0..per).fold(0u64, |a, field| a | 1 << (field * bits));
        let bias = ones * ((1u64 << bits) - len as u64);
        let top = ones << (bits - 1);
        let full = entries / per;
        let (whole, tail) = self.words.split_at(full);
        for &word in whole {
            let sum = word.wrapping_add(bias);
            if carry_out(word, bias, sum) & top != 0 {
                return Err(first_bad(word, per, bits, len));
            }
        }
        // The last word's fields past `entries` are padding: whatever they
        // hold, the scan never reads them.
        let rest = entries - full * per;
        if rest > 0
            && let Some(&word) = tail.first()
        {
            let used = (1u64 << (rest * bits)) - 1;
            let sum = word.wrapping_add(bias & used);
            if carry_out(word, bias & used, sum) & top & used != 0 {
                return Err(first_bad(word, rest, bits, len));
            }
        }
        Ok(())
    }
    /// `PalettedContainer.write`: the leading bits byte, the palette entries
    /// (none for the global palette) and the raw longs, exactly as resident.
    pub fn to_wire(&self) -> (u8, Vec<u32>, &[u64]) {
        let palette = match &self.palette {
            Palette::Single(value) => vec![*value],
            Palette::List(list) => list.clone(),
            Palette::Global => Vec::new(),
        };
        (self.bits, palette, &self.words)
    }
    /// `PalettedContainer.pack`: distinct values in index order, indices
    /// re-encoded for the saved bit width.
    pub fn pack(&self) -> Packed {
        let entries = self.strategy.entries();
        // One value in every cell (air, stone, a filled section): the packed
        // form is that value and no indices, which `uniform` reads off the
        // stored words. Unpacking the 4,096 cells first to discover the same
        // thing is most of a section's save cost, and most sections of a
        // column hold one value.
        if let Some(value) = self.uniform() {
            return Packed {
                palette: vec![value],
                bits: 0,
                data: None,
            };
        }
        assert!(entries <= MAX_ENTRIES);
        let mut ids = [0u16; MAX_ENTRIES];
        let ids = &mut ids[..entries];
        let palette = self.first_seen_ids(ids);
        let bits = match self.strategy.config(ceil_log2(palette.len())) {
            Config::Single => 0,
            Config::List(bits) => bits,
            Config::Global => ceil_log2(palette.len()),
        };
        let data =
            (bits != 0).then(|| pack_words(bits, entries, ids.iter().map(|&id| u32::from(id))));
        Packed {
            palette,
            bits,
            data,
        }
    }
    /// The distinct values in first-occurrence order, and each entry's index in them.
    fn first_seen_ids(&self, ids: &mut [u16]) -> Vec<u32> {
        let mut palette = Vec::new();
        match &self.palette {
            Palette::Single(value) => {
                ids.fill(0);
                palette.push(*value);
            }
            Palette::List(list) => {
                let mut remap = [u16::MAX; 1 << 8];
                self.map_raw(ids, |raw| {
                    let id = &mut remap[raw];
                    if *id == u16::MAX {
                        let value = list[raw];
                        *id = match palette.iter().position(|&v| v == value) {
                            Some(seen) => seen as u16,
                            None => {
                                palette.push(value);
                                palette.len() as u16 - 1
                            }
                        };
                    }
                    *id
                });
            }
            Palette::Global if u32::from(self.bits) <= DENSE_VALUES.trailing_zeros() => {
                DENSE_IDS.with(|table| {
                    let mut table = table.borrow_mut();
                    self.map_raw(ids, |value| {
                        if table.len() <= value {
                            table.resize(value + 1, 0);
                        }
                        if table[value] == 0 {
                            palette.push(value as u32);
                            table[value] = palette.len() as u32;
                        }
                        (table[value] - 1) as u16
                    });
                    for &v in &palette {
                        table[v as usize] = 0;
                    }
                });
            }
            Palette::Global => {
                let mut lookup: crate::fast_hash::FxHashMap<usize, u16> = Default::default(); // LOOKUP
                self.map_raw(ids, |value| {
                    *lookup.entry(value).or_insert_with(|| {
                        palette.push(value as u32);
                        palette.len() as u16 - 1
                    })
                });
            }
        }
        palette
    }
    /// Writes `id(raw)` for every stored raw index, word by word.
    fn map_raw(&self, ids: &mut [u16], mut id: impl FnMut(usize) -> u16) {
        let bits = usize::from(self.bits);
        let per = 64 / bits;
        let m = mask(self.bits);
        for (chunk, &word) in ids.chunks_mut(per).zip(&self.words) {
            for (slot, cell) in chunk.iter_mut().enumerate() {
                *cell = id(((word >> (slot * bits)) & m) as usize);
            }
        }
    }
    /// `PalettedContainer.unpack`: a container from the saved form.
    pub fn from_packed(
        strategy: Strategy,
        palette: Vec<u32>,
        data: Option<&[u64]>,
    ) -> Result<Self, PaletteError> {
        if palette.is_empty() {
            return Err(PaletteError::BadPalette { len: 0 });
        }
        let config = strategy.config(ceil_log2(palette.len()));
        let entries = strategy.entries();
        let disc_bits = match config {
            Config::Single => return Ok(Self::new(strategy, palette[0])),
            Config::List(bits) => bits,
            Config::Global => ceil_log2(palette.len()),
        };
        let data = data.ok_or(PaletteError::BadStorage {
            expected: storage_len(disc_bits, entries),
            actual: 0,
        })?;
        let expected = storage_len(disc_bits, entries);
        if data.len() != expected {
            return Err(PaletteError::BadStorage {
                expected,
                actual: data.len(),
            });
        }
        if let Config::List(bits) = config {
            // List palettes already use the saved indices as resident storage.
            // Validate them without allocating an unpacked copy that is unused.
            let container = Self {
                strategy,
                bits,
                words: data.to_vec(),
                palette: Palette::List(palette),
            };
            container.check_indices()?;
            return Ok(container);
        }
        let mut ids = Vec::with_capacity(entries);
        for i in 0..entries {
            let index = read(data, disc_bits, i);
            if index as usize >= palette.len() {
                return Err(PaletteError::BadIndex {
                    index,
                    palette: palette.len(),
                });
            }
            ids.push(index);
        }
        Ok(Self::build(strategy, palette, &ids))
    }
    /// Whether any palette entry satisfies `predicate` (`maybeHas`): entries
    /// no longer used by any position still count.
    pub fn maybe_has(&self, mut predicate: impl FnMut(u32) -> bool) -> bool {
        match &self.palette {
            Palette::Single(value) => predicate(*value),
            Palette::List(list) => list.iter().any(|&v| predicate(v)),
            Palette::Global => (0..1u32 << self.bits.min(31)).any(predicate),
        }
    }
    /// Whether any entry satisfies `predicate`. Unlike [`Self::maybe_has`],
    /// palette entries no entry uses any more don't count.
    pub fn has(&self, mut predicate: impl FnMut(u32) -> bool) -> bool {
        let list = match &self.palette {
            Palette::Single(value) => return predicate(*value),
            Palette::List(list) => list,
            Palette::Global => {
                let (bits, entries) = (usize::from(self.bits), self.strategy.entries());
                let per = 64 / bits;
                let mask = (1u64 << bits) - 1;
                let mut left = entries;
                for &word in &self.words {
                    let take = left.min(per);
                    let mut w = word;
                    for _ in 0..take {
                        if predicate((w & mask) as u32) {
                            return true;
                        }
                        w >>= bits;
                    }
                    left -= take;
                    if left == 0 {
                        break;
                    }
                }
                return false;
            }
        };
        let mut match_indices = [0usize; 4];
        let mut match_bits = [0u64; 4];
        let mut count = 0usize;
        for (i, &v) in list.iter().enumerate() {
            if predicate(v) {
                if count < 4 {
                    match_indices[count] = i;
                }
                match_bits[(i >> 6) & 3] |= 1u64 << (i & 63);
                count += 1;
            }
        }
        if count == 0 || count == list.len() {
            return count != 0;
        }
        let (bits, entries) = (usize::from(self.bits), self.strategy.entries());
        let per = 64 / bits;
        let mask = (1u64 << bits) - 1;
        // The words whose fields all hold entries; the last may be partial.
        let full = entries / per;
        let tail = entries - full * per;
        if count <= 4 {
            // A field-wise zero test of each word XORed with each matching
            // index in every field: `(v - lo) & !v & hi` is non-zero exactly
            // when some field of `v` is zero. Checking all matching indices
            // per word avoids rescanning the full container when an earlier
            // palette entry is stale and a later one appears immediately.
            let lo = (0..per).fold(0u64, |a, f| a | 1 << (f * bits));
            let hi = lo << (bits - 1);
            let words = &self.words[..full];
            let found = match count {
                1 => {
                    let p0 = lo * match_indices[0] as u64;
                    words.iter().any(|&w| {
                        let v = w ^ p0;
                        v.wrapping_sub(lo) & !v & hi != 0
                    })
                }
                2 => {
                    let p0 = lo * match_indices[0] as u64;
                    let p1 = lo * match_indices[1] as u64;
                    words.iter().any(|&w| {
                        let v0 = w ^ p0;
                        let v1 = w ^ p1;
                        ((v0.wrapping_sub(lo) & !v0) | (v1.wrapping_sub(lo) & !v1)) & hi != 0
                    })
                }
                3 => {
                    let p0 = lo * match_indices[0] as u64;
                    let p1 = lo * match_indices[1] as u64;
                    let p2 = lo * match_indices[2] as u64;
                    words.iter().any(|&w| {
                        let v0 = w ^ p0;
                        let v1 = w ^ p1;
                        let v2 = w ^ p2;
                        ((v0.wrapping_sub(lo) & !v0)
                            | (v1.wrapping_sub(lo) & !v1)
                            | (v2.wrapping_sub(lo) & !v2))
                            & hi
                            != 0
                    })
                }
                _ => {
                    let p0 = lo * match_indices[0] as u64;
                    let p1 = lo * match_indices[1] as u64;
                    let p2 = lo * match_indices[2] as u64;
                    let p3 = lo * match_indices[3] as u64;
                    words.iter().any(|&w| {
                        let v0 = w ^ p0;
                        let v1 = w ^ p1;
                        let v2 = w ^ p2;
                        let v3 = w ^ p3;
                        ((v0.wrapping_sub(lo) & !v0)
                            | (v1.wrapping_sub(lo) & !v1)
                            | (v2.wrapping_sub(lo) & !v2)
                            | (v3.wrapping_sub(lo) & !v3))
                            & hi
                            != 0
                    })
                }
            };
            if found {
                return true;
            }
            if tail > 0 {
                let mut w = self.words[full];
                for _ in 0..tail {
                    let idx = (w & mask) as usize;
                    if (match_bits[(idx >> 6) & 3] >> (idx & 63)) & 1 != 0 {
                        return true;
                    }
                    w >>= bits;
                }
            }
            return false;
        }
        if bits <= 6 {
            let match_mask = match_bits[0];
            let mut left = entries;
            for &word in &self.words {
                let take = left.min(per);
                let mut w = word;
                for _ in 0..take {
                    if (match_mask >> (w & mask)) & 1 != 0 {
                        return true;
                    }
                    w >>= bits;
                }
                left -= take;
                if left == 0 {
                    break;
                }
            }
            return false;
        }
        let mut left = entries;
        for &word in &self.words {
            let take = left.min(per);
            let mut w = word;
            for _ in 0..take {
                let idx = (w & mask) as usize;
                if (match_bits[idx >> 6] >> (idx & 63)) & 1 != 0 {
                    return true;
                }
                w >>= bits;
            }
            left -= take;
            if left == 0 {
                break;
            }
        }
        false
    }
    /// Heap bytes held by the palette and the storage.
    pub fn heap_bytes(&self) -> usize {
        self.words.capacity() * 8
            + match &self.palette {
                Palette::List(list) => list.capacity() * 4,
                _ => 0,
            }
    }
}
impl PartialEq for PalettedContainer {
    /// Equal when every entry is. The same width, palette and words are the
    /// same entries, whatever they are: compared without reading each.
    fn eq(&self, other: &Self) -> bool {
        let entries = self.strategy.entries();
        if entries != other.strategy.entries() {
            return false;
        }
        let same_palette = match (&self.palette, &other.palette) {
            (Palette::Single(a), Palette::Single(b)) => a == b,
            (Palette::List(a), Palette::List(b)) => a == b,
            (Palette::Global, Palette::Global) => true,
            _ => false,
        };
        if same_palette && self.bits == other.bits && self.words == other.words {
            return true;
        }
        (0..entries).all(|i| self.get(i) == other.get(i))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const BLOCKS: Strategy = Strategy::blocks(16);
    const BIOMES: Strategy = Strategy::biomes(7);

    #[test]
    fn locate_matches_division_for_every_width() {
        for bits in 1..=32u8 {
            let per = 64 / usize::from(bits);
            for i in 0..4096 {
                let expected = (i / per, ((i % per) * usize::from(bits)) as u32);
                assert_eq!(locate(bits, i), expected, "{bits} bits, entry {i}");
            }
        }
    }
    fn rng(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }
    #[test]
    fn runs_read_the_stored_values() {
        let mut state = 0x9E37_79B9_7F4A_7C15;
        // One value, a list palette, and the global palette.
        for distinct in [1u64, 5, 3000] {
            let values: Vec<u32> = (0..4096)
                .map(|_| (rng(&mut state) % distinct) as u32)
                .collect();
            let container = PalettedContainer::from_values(BLOCKS, &values);
            for start in 0..4095 {
                let mut pair = [u32::MAX; 2];
                container.get_run(start, &mut pair);
                assert_eq!(pair, values[start..start + 2]);
            }
            for _ in 0..200 {
                let start = (rng(&mut state) % 4096) as usize;
                let len = (rng(&mut state) % 20) as usize;
                let len = len.min(4096 - start);
                let mut run = vec![u32::MAX; len];
                container.get_run(start, &mut run);
                assert_eq!(
                    run,
                    values[start..start + len],
                    "{distinct} values, {start}+{len}"
                );
            }
        }
    }
    #[test]
    fn containers_stored_alike_are_the_same() {
        let values: Vec<u32> = (0..4096).map(|i| (i % 7) as u32).collect();
        let a = PalettedContainer::from_values(BLOCKS, &values);
        assert!(a.same_storage(&a.clone()));
        let mut b = a.clone();
        b.set(100, 3);
        assert!(!a.same_storage(&b));
        // the same values stored another way are not found alike (the caller unpacks those)
        let mut c = PalettedContainer::new(BLOCKS, 0);
        for (i, &v) in values.iter().enumerate() {
            c.set(i, v);
        }
        assert!(PalettedContainer::new(BLOCKS, 5).same_storage(&PalettedContainer::new(BLOCKS, 5)));
        assert!(
            !PalettedContainer::new(BLOCKS, 5).same_storage(&PalettedContainer::new(BLOCKS, 6))
        );
        let mut out = vec![0; 4096];
        c.unpack(&mut out);
        assert_eq!(out, values);
    }
    #[test]
    fn grows_through_vanilla_widths() {
        let mut c = PalettedContainer::new(BLOCKS, 0);
        assert_eq!((c.bits(), c.palette_len()), (0, 1));
        let mut expected = Vec::new();
        for n in 1..=300u32 {
            c.set(n as usize, n);
            expected.push(match n + 1 {
                2..=16 => 4,
                17..=32 => 5,
                33..=64 => 6,
                65..=128 => 7,
                129..=256 => 8,
                _ => 16,
            });
            assert_eq!(c.bits(), *expected.last().unwrap(), "after {n} values");
        }
        assert!(c.is_global());
        for n in 1..=300u32 {
            assert_eq!(c.get(n as usize), n);
        }
        let mut b = PalettedContainer::new(BIOMES, 3);
        for n in 1..=9u32 {
            b.set(n as usize, n + 3);
            let want = match n + 1 {
                2 => 1,
                3..=4 => 2,
                5..=8 => 3,
                _ => 7,
            };
            assert_eq!(b.bits(), want, "after {n} biomes");
        }
    }
    #[test]
    fn matches_a_plain_array_under_random_edits() {
        for (strategy, distinct) in [(BLOCKS, 700u64), (BLOCKS, 12), (BIOMES, 9), (BIOMES, 3)] {
            let entries = strategy.entries();
            let mut state = 0x1234_5678_9ABC_DEF1u64;
            let mut c = PalettedContainer::new(strategy, 5);
            let mut plain = vec![5u32; entries];
            for _ in 0..20_000 {
                let r = rng(&mut state);
                let i = (r % entries as u64) as usize;
                let v = ((r >> 20) % distinct) as u32 * 7;
                assert_eq!(c.set(i, v), plain[i]);
                plain[i] = v;
            }
            let mut out = vec![0; entries];
            c.unpack(&mut out);
            assert_eq!(out, plain);
            for (i, &v) in plain.iter().enumerate() {
                assert_eq!(c.get(i), v);
            }
            let packed = c.pack();
            let loaded = PalettedContainer::from_packed(
                strategy,
                packed.palette.clone(),
                packed.data.as_deref(),
            )
            .unwrap();
            assert_eq!(loaded, c);
            assert_eq!(loaded.pack(), packed);
            let again = PalettedContainer::from_values(strategy, &plain);
            assert_eq!(again, c);
            assert_eq!(again.pack(), packed);
            let (bits, palette, words) = c.to_wire();
            let wire =
                PalettedContainer::from_wire(strategy, bits, palette, words.to_vec()).unwrap();
            assert_eq!(wire, c);
            for wanted in [0, 7, 14, 35, 7 * 699, 5] {
                assert_eq!(
                    c.has(|v| v == wanted || v == wanted + 7),
                    plain.iter().any(|&v| v == wanted || v == wanted + 7),
                    "has {wanted} in {distinct} values"
                );
            }
        }
    }
    #[test]
    fn has_matches_a_scan_at_every_width() {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        for (strategy, distinct) in [
            (BLOCKS, 2u32),
            (BLOCKS, 3),
            (BLOCKS, 17),
            (BLOCKS, 33),
            (BLOCKS, 65),
            (BLOCKS, 129),
            (BIOMES, 2),
            (BIOMES, 3),
            (BIOMES, 5),
        ] {
            let entries = strategy.entries();
            let mut c = PalettedContainer::new(strategy, 0);
            let mut plain = vec![0u32; entries];
            for i in 0..entries {
                let v = (rng(&mut state) % u64::from(distinct)) as u32;
                c.set(i, v);
                plain[i] = v;
            }
            // Take some values away again (stale entries), the last index too.
            for gone in [0, 1, distinct - 1] {
                for i in 0..entries {
                    if plain[i] == gone {
                        c.set(i, distinct);
                        plain[i] = distinct;
                    }
                }
                for m in [3, 5, 7] {
                    let hit = |v: u32| v % m == gone % m;
                    assert_eq!(c.has(hit), plain.iter().any(|&v| hit(v)));
                }
                for wanted in 0..=distinct {
                    for other in [wanted, wanted + 1, wanted + 2, wanted + 3, wanted + 4] {
                        let hit = |v: u32| v == wanted || v == other;
                        assert_eq!(
                            c.has(hit),
                            plain.iter().any(|&v| hit(v)),
                            "{distinct} values, {wanted}/{other}, without {gone}"
                        );
                    }
                }
            }
        }
    }
    #[test]
    fn has_ignores_stale_palette_entries() {
        let mut c = PalettedContainer::new(BLOCKS, 0);
        assert!(c.has(|v| v == 0) && !c.has(|v| v == 3));
        c.set(4095, 3);
        assert!(c.has(|v| v == 3));
        c.set(4095, 0);
        assert!(c.maybe_has(|v| v == 3) && !c.has(|v| v == 3));
        for v in 1..=300 {
            c.set(v as usize, v);
        }
        assert!(c.is_global() && c.has(|v| v == 300));
        c.set(300, 0);
        assert!(c.maybe_has(|v| v == 300) && !c.has(|v| v == 300));
    }
    #[test]
    fn uniform_detection_ignores_stale_palette_entries() {
        let mut c = PalettedContainer::new(BLOCKS, 0);
        c.set(10, 3);
        assert!(!c.is_uniform(0));
        c.set(10, 0);
        assert!(c.palette_len() == 2 && c.is_uniform(0) && c.uniform() == Some(0));
        assert!(!c.is_uniform(3));
        for i in 0..4096 {
            c.set(i, 3);
        }
        assert_eq!(c.uniform(), Some(3));
    }
    #[test]
    fn candidate_bits_overwrites_a_reused_mask() {
        let list = PalettedContainer::from_values(
            BLOCKS,
            &(0..4096).map(|i| (i % 7) as u32).collect::<Vec<_>>(),
        );
        let global = PalettedContainer::from_values(
            BLOCKS,
            &(0..4096).map(|i| (i % 300) as u32).collect::<Vec<_>>(),
        );
        let single_false = PalettedContainer::new(BLOCKS, 1);
        let single_true = PalettedContainer::new(BLOCKS, 3);
        for container in [&single_false, &single_true, &list, &global] {
            let mut values = vec![0u32; 4096];
            container.unpack(&mut values);
            let mut expected = vec![0u64; 64];
            for (i, &value) in values.iter().enumerate() {
                if value % 3 == 0 {
                    expected[i >> 6] |= 1 << (i & 63);
                }
            }
            // A destination still holding an earlier answer's bits is
            // overwritten whole, whichever palette storage the container has.
            let mut out = vec![u64::MAX; 64];
            container.candidate_bits(&mut out, |value| value % 3 == 0);
            assert_eq!(out, expected);
        }
    }
    #[test]
    fn rejects_malformed_wire_data() {
        assert!(PalettedContainer::from_wire(BLOCKS, 4, vec![1, 2], vec![0; 255]).is_err());
        assert!(PalettedContainer::from_wire(BLOCKS, 4, vec![1, 2], vec![0x3333; 256]).is_err());
        assert!(PalettedContainer::from_wire(BLOCKS, 4, vec![], vec![0; 256]).is_err());
        assert!(PalettedContainer::from_wire(BLOCKS, 0, vec![1, 2], vec![]).is_err());
        assert!(PalettedContainer::from_wire(BIOMES, 2, vec![1, 2, 3, 4, 5], vec![0; 4]).is_err());
        assert!(PalettedContainer::from_wire(BLOCKS, 0, vec![9], vec![]).is_ok());
    }
    /// Every word of every width against the entry-at-a-time scan, over
    /// valid data, a bad entry anywhere in a word, garbage only in a word's
    /// padding fields, and the last word's padding set to all ones: the same
    /// verdict, and the first offending entry named as before.
    #[test]
    #[ignore = "daily"]
    fn index_check_matches_an_entry_by_entry_scan() {
        fn scan(strategy: Strategy, bits: u8, len: usize, words: &[u64]) -> Result<(), u32> {
            let per = 64 / usize::from(bits);
            for i in 0..strategy.entries() {
                if i / per >= words.len() {
                    break;
                }
                let index = read(words, bits, i);
                if index as usize >= len {
                    return Err(index);
                }
            }
            Ok(())
        }
        fn compare(strategy: Strategy, bits: u8, len: usize, words: &[u64], what: &str) {
            let container = PalettedContainer {
                strategy,
                bits,
                palette: Palette::List((0..len as u32).collect()),
                words: words.to_vec(),
            };
            match (container.check_indices(), scan(strategy, bits, len, words)) {
                (Ok(()), Ok(())) => {}
                (Err(PaletteError::BadIndex { index, palette }), Err(first)) => {
                    assert_eq!((index, palette), (first, len), "{what}");
                }
                (a, b) => panic!("{what}: {a:?} vs {b:?}"),
            }
        }
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        for strategy in [BLOCKS, BIOMES] {
            let entries = strategy.entries();
            let max_len = match strategy.kind {
                Kind::Blocks => 256,
                Kind::Biomes => 8,
            };
            for len in 2..=max_len {
                let bits = match strategy.config(ceil_log2(len)) {
                    Config::List(bits) => bits,
                    _ => unreachable!("{len} entries in a single-value palette"),
                };
                let per = 64 / usize::from(bits);
                let words_len = storage_len(bits, entries);
                let valid = pack_words(bits, entries, (0..entries).map(|i| (i % len) as u32));
                let name = format!("{len} entries, {bits} bits");
                compare(strategy, bits, len, &valid, &name);
                if len == 1 << bits {
                    // No field can hold an index past the palette.
                    continue;
                }
                let top = mask(bits) as usize;
                // A bad entry in the first, a middle and the last field of a
                // word, and in the container's last entry.
                for at in [0, per / 2, per - 1, entries / 2, entries - 1] {
                    let mut bad = valid.clone();
                    let index = (len + (rng(&mut state) % 7) as usize).min(top);
                    write(&mut bad, bits, at, index as u32);
                    compare(strategy, bits, len, &bad, &format!("{name}, bad at {at}"));
                }
                // Garbage in the last word's padding fields only.
                let rest = entries - (words_len - 1) * per;
                if rest < per {
                    let mut padded = valid.clone();
                    padded[words_len - 1] |= u64::MAX << (rest * usize::from(bits));
                    compare(strategy, bits, len, &padded, &format!("{name}, padding"));
                }
                // A whole random word, every field drawn from `0..=len`.
                for _ in 0..64 {
                    let mut words = valid.clone();
                    let word = (rng(&mut state) % words_len as u64) as usize;
                    words[word] = 0;
                    for field in 0..per {
                        let index = (rng(&mut state) % (len as u64 + 1)).min(top as u64);
                        words[word] |= index << (field * usize::from(bits));
                    }
                    compare(
                        strategy,
                        bits,
                        len,
                        &words,
                        &format!("{name}, random word {word}"),
                    );
                }
            }
        }
    }
    #[test]
    fn saved_validation_matches_entrywise_reference() {
        // Keep the previous loader as an independent entry-at-a-time reference:
        // errors, resident palette order and unused storage bits must all agree.
        fn reference(
            strategy: Strategy,
            palette: Vec<u32>,
            data: Option<&[u64]>,
        ) -> Result<PalettedContainer, PaletteError> {
            if palette.is_empty() {
                return Err(PaletteError::BadPalette { len: 0 });
            }
            let config = strategy.config(ceil_log2(palette.len()));
            let entries = strategy.entries();
            let bits = match config {
                Config::Single => return Ok(PalettedContainer::new(strategy, palette[0])),
                Config::List(bits) => bits,
                Config::Global => ceil_log2(palette.len()),
            };
            let expected = storage_len(bits, entries);
            let data = data.ok_or(PaletteError::BadStorage {
                expected,
                actual: 0,
            })?;
            if data.len() != expected {
                return Err(PaletteError::BadStorage {
                    expected,
                    actual: data.len(),
                });
            }
            let mut ids = Vec::with_capacity(entries);
            for i in 0..entries {
                let index = read(data, bits, i);
                if index as usize >= palette.len() {
                    return Err(PaletteError::BadIndex {
                        index,
                        palette: palette.len(),
                    });
                }
                ids.push(index);
            }
            Ok(match config {
                Config::List(bits) => PalettedContainer {
                    strategy,
                    bits,
                    palette: Palette::List(palette),
                    words: data.to_vec(),
                },
                _ => PalettedContainer::build(strategy, palette, &ids),
            })
        }
        fn compare(strategy: Strategy, palette: &[u32], data: Option<&[u64]>) {
            let expected = reference(strategy, palette.to_vec(), data);
            let actual = PalettedContainer::from_packed(strategy, palette.to_vec(), data);
            match (actual, expected) {
                (Ok(a), Ok(b)) => {
                    assert_eq!(a.strategy, b.strategy);
                    assert_eq!(a.bits, b.bits);
                    assert_eq!(a.palette, b.palette);
                    assert_eq!(a.words, b.words);
                }
                (Err(a), Err(b)) => assert_eq!(a, b),
                (a, b) => panic!("loader disagreement: {a:?} vs {b:?}"),
            }
        }
        for strategy in [BLOCKS, BIOMES] {
            for len in [
                0, 1, 2, 3, 4, 5, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129, 255,
                256, 257, 511, 512, 513, 1023, 1024, 1025, 2047, 2048, 2049, 4096, 4097,
            ] {
                let palette: Vec<u32> = (0..len).map(|i| (i as u32 * 7) % 127).collect();
                compare(strategy, &palette, None);
                compare(strategy, &palette, Some(&[]));
                if len <= 1 {
                    compare(strategy, &palette, Some(&[u64::MAX]));
                    continue;
                }
                let bits = match strategy.config(ceil_log2(len)) {
                    Config::List(bits) => bits,
                    _ => ceil_log2(len),
                };
                let entries = strategy.entries();
                let mut words = pack_words(bits, entries, (0..entries).map(|i| (i % len) as u32));
                compare(strategy, &palette, Some(&words));
                compare(strategy, &palette, Some(&words[..words.len() - 1]));
                // Nonzero padding in every word and in the final partial word
                // is legal and must be preserved by resident list palettes.
                let per = 64 / usize::from(bits);
                for (word, positions) in words.iter_mut().zip((0..entries).step_by(per)) {
                    let used = (entries - positions).min(per) * usize::from(bits);
                    if used < 64 {
                        *word |= u64::MAX << used;
                    }
                }
                compare(strategy, &palette, Some(&words));
                if len < 1usize << bits {
                    for i in [0, per - 1, per, entries / 2, entries - 1] {
                        let mut invalid = words.clone();
                        write(&mut invalid, bits, i, len as u32);
                        // A second invalid entry verifies first-error ordering.
                        write(&mut invalid, bits, entries - 1, mask(bits) as u32);
                        compare(strategy, &palette, Some(&invalid));
                    }
                }
            }
        }
    }
    #[test]
    fn division_magic_is_exact() {
        for bits in 1..=32u8 {
            let per = 64 / usize::from(bits);
            for i in 0..4096usize {
                assert_eq!(locate(bits, i).0, i / per, "bits {bits} index {i}");
            }
        }
    }

    /// The pre-optimization `unpack`, kept to compare against in the benchmark.
    fn baseline_unpack(c: &PalettedContainer, out: &mut [u32]) {
        match &c.palette {
            Palette::Single(value) => out.fill(*value),
            palette => {
                let bits = usize::from(c.bits);
                let per = 64 / bits;
                let m = mask(c.bits);
                for (chunk, &word) in out.chunks_mut(per).zip(&c.words) {
                    for (slot, cell) in chunk.iter_mut().enumerate() {
                        let id = ((word >> (slot * bits)) & m) as u32;
                        *cell = match palette {
                            Palette::List(list) => list[id as usize],
                            _ => id,
                        };
                    }
                }
            }
        }
    }

    /// `unpack` against the pre-optimization implementation, for a list palette
    /// and the global palette. The result is checked before timing; 25 measured
    /// rounds alternate order and report the median and best microsecond-per-call.
    #[test]
    #[ignore = "microbenchmark; run with --ignored --nocapture"]
    fn benchmark_unpack() {
        use std::{hint::black_box, time::Instant};
        let values: Vec<u32> = (0..4096).map(|i| (i % 12) as u32).collect();
        let list = PalettedContainer::from_values(BLOCKS, &values);
        let global = PalettedContainer::from_values(
            BLOCKS,
            &(0..4096).map(|i| (i * 3) as u32).collect::<Vec<_>>(),
        );
        for (name, container) in [("list", &list), ("global", &global)] {
            let mut expected = vec![0u32; 4096];
            baseline_unpack(container, &mut expected);
            let mut out = vec![0u32; 4096];
            container.unpack(&mut out);
            assert_eq!(expected, out, "unpack {name} differs");
            let mut times = [Vec::new(), Vec::new()];
            for round in 0..25 {
                for optimized in [round % 2 == 0, round % 2 != 0] {
                    let started = Instant::now();
                    for _ in 0..2000 {
                        if optimized {
                            container.unpack(black_box(&mut out));
                        } else {
                            baseline_unpack(black_box(container), black_box(&mut out));
                        }
                    }
                    if round > 0 {
                        times[usize::from(optimized)]
                            .push(started.elapsed().as_secs_f64() * 1e6 / 2000.0);
                    }
                }
            }
            for values in &mut times {
                values.sort_by(f64::total_cmp);
            }
            let median = |v: &[f64]| v[v.len() / 2];
            println!(
                "unpack {name} median: baseline {:.3} us optimized {:.3} us speedup {:.3}x",
                median(&times[0]),
                median(&times[1]),
                median(&times[0]) / median(&times[1])
            );
            println!(
                "unpack {name} best:   baseline {:.3} us optimized {:.3} us speedup {:.3}x",
                times[0][0],
                times[1][0],
                times[0][0] / times[1][0]
            );
        }
    }

    /// The pre-optimization `palette_ids` (scan, then a SipHash map), kept to
    /// compare against.
    fn baseline_palette_ids(values: &[u32]) -> (Vec<u32>, Vec<u32>) {
        let mut palette: Vec<u32> = Vec::new();
        let mut small = true;
        let mut lookup: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
        let mut ids = Vec::with_capacity(values.len());
        for &value in values {
            let id = if small {
                match palette.iter().position(|&v| v == value) {
                    Some(id) => id as u32,
                    None => {
                        palette.push(value);
                        if palette.len() > 16 {
                            small = false;
                            lookup.extend(palette.iter().enumerate().map(|(i, &v)| (v, i as u32)));
                        }
                        palette.len() as u32 - 1
                    }
                }
            } else {
                *lookup.entry(value).or_insert_with(|| {
                    palette.push(value);
                    palette.len() as u32 - 1
                })
            };
            ids.push(id);
        }
        (palette, ids)
    }
    /// Sections like the ones saved: stone, ores and caves under dirt, grass
    /// and air; a mixed surface (plants, leaves, logs) in short runs; a
    /// global palette; ids past the table; and biomes.
    fn palette_cases() -> Vec<(&'static str, Vec<u32>)> {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut terrain = Vec::with_capacity(4096);
        for i in 0..4096u32 {
            let y = i >> 8;
            let r = rng(&mut state);
            terrain.push(match y {
                0..=8 if r.is_multiple_of(40) => 2000 + (r >> 8) as u32 % 6,
                0..=8 if r.is_multiple_of(13) => 0,
                0..=8 => 1,
                9..=10 => 10,
                11 => 9,
                _ => 0,
            });
        }
        let mut surface = Vec::with_capacity(4096);
        while surface.len() < 4096 {
            let r = rng(&mut state);
            let run = 1 + (r % 8) as usize;
            let v = 100 + ((r >> 8) % 24) as u32 * 37;
            surface.extend(std::iter::repeat_n(v, run.min(4096 - surface.len())));
        }
        let global: Vec<u32> = (0..4096)
            .map(|_| (rng(&mut state) % 600) as u32 * 41)
            .collect();
        let large: Vec<u32> = (0..4096)
            .map(|i| {
                if i % 3 == 0 {
                    70_000 + (rng(&mut state) % 40) as u32
                } else {
                    i as u32 % 20
                }
            })
            .collect();
        let biomes: Vec<u32> = (0..64).map(|i| [3, 3, 3, 7, 7, 12][i % 6]).collect();
        vec![
            ("terrain", terrain),
            ("surface", surface),
            ("global", global),
            ("large ids", large),
            ("biomes", biomes),
            ("single", vec![5; 4096]),
            ("seventeen", (0..4096).map(|i| (i % 17) as u32).collect()),
        ]
    }
    #[test]
    fn palette_ids_match_first_occurrence_order() {
        for (name, values) in palette_cases() {
            assert_eq!(
                palette_ids(&values),
                baseline_palette_ids(&values),
                "{name}"
            );
            // The table is left clean for the next section.
            assert_eq!(
                palette_ids(&values),
                baseline_palette_ids(&values),
                "{name} again"
            );
        }
        DENSE_IDS.with(|t| assert!(t.borrow().iter().all(|&slot| slot == 0)));
    }
    /// `palette_ids` against the pre-optimization implementation over the
    /// cases above. 25 measured rounds alternate order and report the median
    /// microseconds per call.
    #[test]
    #[ignore = "microbenchmark; run with --ignored --nocapture"]
    fn benchmark_palette_ids() {
        use std::{hint::black_box, time::Instant};
        for (name, values) in palette_cases() {
            let mut times = [Vec::new(), Vec::new()];
            for round in 0..25 {
                for optimized in [round % 2 == 0, round % 2 != 0] {
                    let started = Instant::now();
                    for _ in 0..500 {
                        if optimized {
                            black_box(palette_ids(black_box(&values)));
                        } else {
                            black_box(baseline_palette_ids(black_box(&values)));
                        }
                    }
                    if round > 0 {
                        times[usize::from(optimized)]
                            .push(started.elapsed().as_secs_f64() * 1e6 / 500.0);
                    }
                }
            }
            for t in &mut times {
                t.sort_by(f64::total_cmp);
            }
            let (base, new) = (times[0][times[0].len() / 2], times[1][times[1].len() / 2]);
            println!(
                "palette_ids {name}: baseline {base:.2} us, new {new:.2} us, {:.2}x",
                base / new
            );
        }
    }
    /// `pack` as it was before a section of one value was answered from its
    /// words: every cell unpacked, then the distinct values found again.
    fn baseline_pack(c: &PalettedContainer) -> Packed {
        let entries = c.strategy.entries();
        let mut values = vec![0u32; entries];
        c.unpack(&mut values);
        let (palette, ids) = palette_ids(&values);
        let bits = match c.strategy.config(ceil_log2(palette.len())) {
            Config::Single => 0,
            Config::List(bits) => bits,
            Config::Global => ceil_log2(palette.len()),
        };
        let data = (bits != 0).then(|| pack_words(bits, entries, ids.iter().copied()));
        Packed {
            palette,
            bits,
            data,
        }
    }
    /// A container holding `value` in every cell while stored in the global
    /// palette's width, which `set` keeps once a section has used it.
    fn global_uniform(value: u32) -> PalettedContainer {
        let bits = BLOCKS.global_bits;
        let width = usize::from(bits);
        let per = 64 / width;
        let pattern = (0..per).fold(0u64, |word, slot| word | u64::from(value) << (slot * width));
        PalettedContainer {
            strategy: BLOCKS,
            bits,
            palette: Palette::Global,
            words: vec![pattern; BLOCKS.entries().div_ceil(per)],
        }
    }
    /// Sections saved from a column: one value (a single palette, and a list
    /// palette whose other entry died), mixed terrain, the global palette
    /// holding one value, and biomes.
    fn pack_cases() -> Vec<(&'static str, PalettedContainer)> {
        let mixed: Vec<u32> = (0..4096).map(|i| (i % 12) as u32).collect();
        let mut dead = PalettedContainer::new(BLOCKS, 5);
        dead.set(100, 9);
        dead.set(100, 5);
        let biomes: Vec<u32> = (0..64).map(|i| (i % 6) as u32 * 2).collect();
        let mut reordered = PalettedContainer::new(BLOCKS, 0);
        for i in 0..4096 {
            reordered.set(4095 - i, (i % 40) as u32 * 3);
        }
        let global: Vec<u32> = (0..4096).map(|i| (i * 7 % 3001) as u32).collect();
        let wide: Vec<u32> = (0..4096).map(|i| 70_000 + (i % 300) as u32 * 13).collect();
        let cycle = pack_words(4, 4096, (0..4096).map(|i| (i % 4) as u32));
        let twice = PalettedContainer::from_wire(BLOCKS, 4, vec![5, 9, 5, 7], cycle).unwrap();
        vec![
            ("single", PalettedContainer::new(BLOCKS, 5)),
            ("dead slot", dead),
            ("mixed", PalettedContainer::from_values(BLOCKS, &mixed)),
            ("reordered list", reordered),
            ("list holding a value twice", twice),
            ("global", PalettedContainer::from_values(BLOCKS, &global)),
            (
                "wide global",
                PalettedContainer::from_values(Strategy::blocks(20), &wide),
            ),
            (
                "terrain",
                PalettedContainer::from_values(BLOCKS, &palette_cases()[0].1),
            ),
            ("global uniform", global_uniform(3000)),
            ("biomes", PalettedContainer::from_values(BIOMES, &biomes)),
        ]
    }
    #[test]
    fn pack_matches_unpacking_every_section() {
        for (name, container) in pack_cases() {
            assert_eq!(container.pack(), baseline_pack(&container), "{name}");
        }
    }
    /// A section of one value saves as that value and no indices, whatever its
    /// stored palette looks like: a single palette, a list whose other entry was
    /// overwritten, or the global palette.
    #[test]
    fn uniform_sections_pack_as_one_entry() {
        let mut dead = PalettedContainer::new(BLOCKS, 5);
        dead.set(100, 9);
        dead.set(100, 5);
        for (name, container, value) in [
            ("single", PalettedContainer::new(BLOCKS, 5), 5),
            ("dead slot", dead, 5),
            ("global", global_uniform(3000), 3000),
        ] {
            assert_eq!(
                container.pack(),
                Packed {
                    palette: vec![value],
                    bits: 0,
                    data: None,
                },
                "{name}"
            );
        }
    }
    /// `pack` against the unpacking implementation, over the cases above. 25
    /// measured rounds alternate order and report the median microseconds per
    /// call.
    #[test]
    #[ignore = "microbenchmark; run with --ignored --nocapture"]
    fn benchmark_pack() {
        use std::{hint::black_box, time::Instant};
        for (name, container) in pack_cases() {
            let reps = if container.uniform().is_some() {
                2000
            } else {
                200
            };
            let mut times = [Vec::new(), Vec::new()];
            for round in 0..25 {
                for optimized in [round % 2 == 0, round % 2 != 0] {
                    let started = Instant::now();
                    for _ in 0..reps {
                        if optimized {
                            black_box(container.pack());
                        } else {
                            black_box(baseline_pack(black_box(&container)));
                        }
                    }
                    if round > 0 {
                        times[usize::from(optimized)]
                            .push(started.elapsed().as_secs_f64() * 1e6 / f64::from(reps));
                    }
                }
            }
            for t in &mut times {
                t.sort_by(f64::total_cmp);
            }
            let (base, new) = (times[0][times[0].len() / 2], times[1][times[1].len() / 2]);
            println!(
                "pack {name}: baseline {base:.2} us, new {new:.2} us, {:.2}x",
                base / new
            );
        }
    }

    #[test]
    fn candidate_bits_matches_entrywise_across_all_widths_and_predicates() {
        for (strategy, distinct_counts) in [
            (Strategy::biomes(16), &[1usize, 2, 4, 8, 20][..]),
            (BLOCKS, &[1usize, 2, 16, 20, 40, 100, 200, 300][..]),
        ] {
            let entries = strategy.entries();
            for &distinct in distinct_counts {
                let values: Vec<u32> = (0..entries)
                    .map(|i| ((i * 37 + 11) % distinct) as u32)
                    .collect();
                let container = PalettedContainer::from_values(strategy, &values);
                for mode in 0..3 {
                    let pred = |v: u32| match mode {
                        0 => false,
                        1 => true,
                        _ => v.is_multiple_of(3),
                    };
                    let mut expected = vec![0u64; entries / 64];
                    for (i, &v) in values.iter().enumerate() {
                        if pred(v) {
                            expected[i >> 6] |= 1u64 << (i & 63);
                        }
                    }
                    // Start with dirty bits in `actual` to verify every branch overwrites `out`.
                    let mut actual = vec![0xAAAA_5555_AAAA_5555u64; entries / 64];
                    container.candidate_bits(&mut actual, pred);
                    assert_eq!(
                        actual,
                        expected,
                        "strategy={strategy:?} distinct={distinct} bits={} mode={mode}",
                        container.bits()
                    );
                }
            }
        }
    }

    #[test]
    fn has_matches_live_values_across_widths_and_tail() {
        // Cover single, list palettes at 4..=8 bits (5, 6, 7 leave a partial tail word),
        // stale palette entries, count <= 4 and count > 4, and global palettes.
        for distinct in [1usize, 2, 16, 17, 33, 65, 129, 255, 300] {
            let mut values = [0u32; 4096];
            for (i, slot) in values.iter_mut().enumerate() {
                *slot = (i % distinct) as u32;
            }
            let mut container = PalettedContainer::from_values(BLOCKS, &values);
            // Put a stale entry in the palette (not present in any cell) and a unique
            // value only at the very last entry (tail word for 5/6/7-bit storage).
            if (2..=254).contains(&distinct) {
                container.set(0, 9999);
                container.set(0, values[0]);
                container.set(4095, 8888);
                values[4095] = 8888;
            }
            // No match
            assert!(!container.has(|v| v == 7777), "distinct={distinct}");
            // Stale entry only -> false
            assert!(!container.has(|v| v == 9999), "distinct={distinct}");
            // Stale + tail live entry (count = 2) -> true
            if (2..=254).contains(&distinct) {
                assert!(
                    container.has(|v| v == 9999 || v == 8888),
                    "distinct={distinct}"
                );
            }
            // All entries match -> true
            assert!(container.has(|_| true), "distinct={distinct}");
            // A predicate matching a single palette entry (the `count <= 4` path).
            assert!(
                container.has(|v| v < 10 && v % 2 == 1)
                    == values.iter().any(|&v| v < 10 && v % 2 == 1),
                "distinct={distinct}"
            );
            assert!(
                container.has(|v| v == 8888 || (5000..5010).contains(&v)) == values.contains(&8888),
                "distinct={distinct}"
            );
        }
        // Global palette with only index 4095 matching
        let mut vals = [0u32; 4096];
        for i in 0..300 {
            vals[i] = i as u32;
        }
        vals[4095] = 12345;
        let global = PalettedContainer::from_values(BLOCKS, &vals);
        assert!(global.is_global());
        assert!(global.has(|v| v == 12345));
        assert!(!global.has(|v| v == 54321));
    }

    #[test]
    fn has_matches_a_scan_with_stale_entries_and_a_live_value_only_in_the_tail() {
        // Palettes of 5, 6, 7 and 8 bits, each with five stale entries (set, then overwritten)
        // and one live value only at the last cell, which for 5, 6 and 7 bits is the partial
        // tail word. Predicates match exactly 3, 4, 5 and 6 palette entries.
        for distinct in [20usize, 40, 100, 200] {
            let mut values = [0u32; 4096];
            for (i, slot) in values.iter_mut().enumerate() {
                *slot = (i % distinct) as u32;
            }
            let mut container = PalettedContainer::from_values(BLOCKS, &values);
            for stale in 9000..9005 {
                container.set(0, stale);
            }
            container.set(0, values[0]);
            container.set(4095, 8888);
            values[4095] = 8888;
            for matched in 3..=6usize {
                // Only stale entries: nothing is live.
                let stale_only = |v: u32| (9000..9000 + matched as u32).contains(&v);
                assert_eq!(
                    container.has(stale_only),
                    values.iter().any(|&v| stale_only(v)),
                    "distinct={distinct} matched={matched} stale only"
                );
                // The live tail value plus `matched - 1` stale entries.
                let with_tail =
                    |v: u32| v == 8888 || (9000..9000 + matched as u32 - 1).contains(&v);
                assert_eq!(
                    container.has(with_tail),
                    values.iter().any(|&v| with_tail(v)),
                    "distinct={distinct} matched={matched} with tail"
                );
            }
        }
    }

    /// `values` stored under `palette` (any order holding each value once) in `bits`-wide words.
    fn list_words(values: &[u32], palette: &[u32], bits: u8) -> Vec<u64> {
        let ids = values
            .iter()
            .map(|v| palette.iter().position(|p| p == v).unwrap() as u32);
        pack_words(bits, values.len(), ids)
    }
    fn assert_same_entries(a: &PalettedContainer, b: &PalettedContainer, what: &str) {
        let entries = a.strategy.entries();
        let (mut left, mut right) = (vec![0; entries], vec![0; entries]);
        a.unpack(&mut left);
        b.unpack(&mut right);
        assert_eq!(left, right, "{what}");
        assert_eq!(a.pack(), b.pack(), "{what}");
        assert!(a == b, "{what}");
    }
    #[test]
    fn adopted_list_words_behave_like_the_values() {
        let mut state = 0x2545_F491_4F6C_DD1D;
        let value_of = |n: u64| n as u32 * 3 + 1;
        for (strategy, widths, extra) in [(BLOCKS, 4..=8u8, 300), (BIOMES, 1..=3, 30)] {
            for bits in widths {
                for distinct in [2u64, (1 << bits) / 2 + 1, 1 << bits] {
                    let entries = strategy.entries();
                    let values: Vec<u32> = (0..entries as u64)
                        .map(|i| match i {
                            i if i < distinct => value_of(i),
                            _ => value_of(rng(&mut state) % distinct),
                        })
                        .collect();
                    let palette: Vec<u32> = (0..distinct).rev().map(value_of).collect();
                    let words = list_words(&values, &palette, bits);
                    let what = format!("{bits} bits, {distinct} values");
                    let mut adopted =
                        PalettedContainer::from_list_words(strategy, palette.clone(), bits, words)
                            .expect(&what);
                    assert_eq!(adopted.bits(), bits, "{what}");
                    assert_eq!(adopted.palette(), Some(&palette[..]), "{what}");
                    for (i, &value) in values.iter().enumerate() {
                        assert_eq!(adopted.get(i), value, "{what}, entry {i}");
                    }
                    let mut reference = PalettedContainer::from_values(strategy, &values);
                    assert_same_entries(&adopted, &reference, &what);
                    for _ in 0..600 {
                        let i = (rng(&mut state) % entries as u64) as usize;
                        let value = value_of(rng(&mut state) % (distinct + extra));
                        assert_eq!(adopted.set(i, value), reference.set(i, value), "{what}");
                    }
                    assert_same_entries(&adopted, &reference, &what);
                }
            }
        }
    }
    #[test]
    fn adopting_one_value_is_a_single_palette() {
        let adopted = PalettedContainer::from_list_words(BLOCKS, vec![7], 0, Vec::new()).unwrap();
        assert!(adopted.same_storage(&PalettedContainer::new(BLOCKS, 7)));
        assert_eq!(adopted.heap_bytes(), 0);
    }
    #[test]
    fn malformed_list_words_are_not_adopted() {
        let values: Vec<u32> = (0..4096).map(|i| (i % 5) as u32).collect();
        let palette: Vec<u32> = (0..5).collect();
        let words = list_words(&values, &palette, 4);
        let adopt = |palette: Vec<u32>, bits: u8, words: Vec<u64>| {
            PalettedContainer::from_list_words(BLOCKS, palette, bits, words)
        };
        assert!(adopt(palette.clone(), 4, words.clone()).is_some());
        assert!(adopt(Vec::new(), 0, Vec::new()).is_none());
        assert!(adopt(vec![1, 2], 0, Vec::new()).is_none());
        assert!(adopt(vec![1], 0, vec![0]).is_none());
        assert!(adopt(palette.clone(), 3, list_words(&values, &palette, 3)).is_none());
        assert!(adopt(palette.clone(), 9, list_words(&values, &palette, 9)).is_none());
        assert!(adopt((0..17).collect(), 4, words.clone()).is_none());
        assert!(adopt(palette.clone(), 4, words[1..].to_vec()).is_none());
        assert!(adopt(vec![0, 1, 2, 3, 1], 4, words.clone()).is_none());
        assert!(adopt(palette[..4].to_vec(), 4, words.clone()).is_none());
        let mut out_of_palette = words.clone();
        out_of_palette[255] |= 0xF << 60;
        assert!(adopt(palette.clone(), 4, out_of_palette).is_none());
        let fives = list_words(&values, &palette, 5);
        let mut padded = fives.clone();
        padded[0] |= 1 << 63;
        assert!(adopt(palette.clone(), 5, fives).is_some());
        assert!(adopt(palette, 5, padded).is_none());
    }
}
