//! fastutil 8.5.18 `LongOpenHashSet`, and the open-addressing core that `ShortOpenHashSet` shares.
use std::fmt;

const LONG_PHI: u64 = 0x9E37_79B9_7F4A_7C15;
const INT_PHI: u32 = 0x9E37_79B9;
/// `Hash.DEFAULT_INITIAL_SIZE`: the expected size of a default-constructed table.
pub(crate) const DEFAULT_INITIAL_SIZE: usize = 16;
/// The largest table `HashCommon.arraySize` accepts.
const MAX_TABLE: u64 = 1 << 30;

/// `HashCommon.mix(long)`.
pub(crate) fn mix_long(x: i64) -> i32 {
    let mut h = (x as u64).wrapping_mul(LONG_PHI);
    h ^= h >> 32;
    (h ^ (h >> 16)) as i32
}

/// `HashCommon.mix(int)`; a `short` key widens to `int` first.
pub(crate) fn mix_int(x: i32) -> i32 {
    let h = (x as u32).wrapping_mul(INT_PHI);
    (h ^ (h >> 16)) as i32
}

/// `HashCommon.arraySize(expected, 0.75f)`.
pub(crate) fn array_size(expected: usize) -> usize {
    let wanted = f64::from(expected as f32 / 0.75_f32).ceil() as u64;
    let size = wanted.next_power_of_two().max(2);
    assert!(
        size <= MAX_TABLE,
        "fastutil table too large for {expected} entries"
    );
    size as usize
}

/// `HashCommon.maxFill(n, 0.75f)`.
pub(crate) fn max_fill(n: usize) -> usize {
    (f64::from(n as f32 * 0.75_f32).ceil() as usize).min(n - 1)
}

/// A primitive key of a fastutil open hash set; the zero key is the one fastutil keeps outside the table.
pub trait OpenKey: Copy + Eq + fmt::Debug {
    const ZERO: Self;
    /// `HashCommon.mix` of this key.
    fn mix(self) -> i32;
}

impl OpenKey for i64 {
    const ZERO: Self = 0;
    fn mix(self) -> i32 {
        mix_long(self)
    }
}

/// fastutil's default-load-factor open hash set: linear probing, backward-shift removal, power-of-two tables.
#[derive(Clone, Debug)]
pub struct OpenHashSet<K: OpenKey> {
    keys: Vec<K>,
    mask: usize,
    min_n: usize,
    max_fill: usize,
    size: usize,
    contains_null: bool,
}

/// `it.unimi.dsi.fastutil.longs.LongOpenHashSet`.
pub type LongOpenHashSet = OpenHashSet<i64>;

impl<K: OpenKey> Default for OpenHashSet<K> {
    fn default() -> Self {
        Self::with_expected(DEFAULT_INITIAL_SIZE)
    }
}

impl<K: OpenKey> OpenHashSet<K> {
    /// `new XOpenHashSet(expected)`.
    pub fn with_expected(expected: usize) -> Self {
        let n = array_size(expected);
        Self {
            keys: vec![K::ZERO; n],
            mask: n - 1,
            min_n: n,
            max_fill: max_fill(n),
            size: 0,
            contains_null: false,
        }
    }

    pub fn len(&self) -> usize {
        self.size
    }

    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    /// The table length `n`, which `clear` keeps.
    pub fn capacity(&self) -> usize {
        self.keys.len()
    }

    fn home(&self, key: K) -> usize {
        key.mix() as u32 as usize & self.mask
    }

    fn slot(&self, key: K) -> usize {
        let mut pos = self.home(key);
        while self.keys[pos] != K::ZERO && self.keys[pos] != key {
            pos = (pos + 1) & self.mask;
        }
        pos
    }

    pub fn contains(&self, key: K) -> bool {
        if key == K::ZERO {
            self.contains_null
        } else {
            self.keys[self.slot(key)] == key
        }
    }

    pub fn add(&mut self, key: K) -> bool {
        if key == K::ZERO {
            if self.contains_null {
                return false;
            }
            self.contains_null = true;
        } else {
            let pos = self.slot(key);
            if self.keys[pos] == key {
                return false;
            }
            self.keys[pos] = key;
        }
        let before = self.size;
        self.size += 1;
        if before >= self.max_fill {
            self.rehash(array_size(self.size + 1));
        }
        true
    }

    pub fn remove(&mut self, key: K) -> bool {
        if key == K::ZERO {
            if !self.contains_null {
                return false;
            }
            self.contains_null = false;
        } else {
            let pos = self.slot(key);
            if self.keys[pos] != key {
                return false;
            }
            self.shift_keys(pos);
        }
        self.size -= 1;
        if self.keys.len() > self.min_n
            && self.size < self.max_fill / 4
            && self.keys.len() > DEFAULT_INITIAL_SIZE
        {
            self.rehash(self.keys.len() / 2);
        }
        true
    }

    /// Empties the set and keeps the table length, as `clear()` does.
    pub fn clear(&mut self) {
        if self.size == 0 {
            return;
        }
        self.size = 0;
        self.contains_null = false;
        self.keys.fill(K::ZERO);
    }

    /// Fastutil's iteration: the zero key first, then the table from its last slot down.
    pub fn iter(&self) -> Iter<'_, K> {
        Iter {
            keys: &self.keys,
            pos: self.keys.len(),
            remaining: self.size,
            zero_pending: self.contains_null,
        }
    }

    fn rehash(&mut self, new_n: usize) {
        let mask = new_n - 1;
        let old = std::mem::replace(&mut self.keys, vec![K::ZERO; new_n]);
        self.mask = mask;
        for &key in old.iter().rev().filter(|&&key| key != K::ZERO) {
            let mut pos = self.home(key);
            while self.keys[pos] != K::ZERO {
                pos = (pos + 1) & mask;
            }
            self.keys[pos] = key;
        }
        self.max_fill = max_fill(new_n);
    }

    fn shift_keys(&mut self, mut pos: usize) {
        loop {
            let last = pos;
            pos = (last + 1) & self.mask;
            loop {
                let current = self.keys[pos];
                if current == K::ZERO {
                    self.keys[last] = K::ZERO;
                    return;
                }
                let slot = self.home(current);
                let movable = if last <= pos {
                    last >= slot || slot > pos
                } else {
                    last >= slot && slot > pos
                };
                if movable {
                    self.keys[last] = current;
                    break;
                }
                pos = (pos + 1) & self.mask;
            }
        }
    }
}

impl<K: OpenKey> Extend<K> for OpenHashSet<K> {
    fn extend<T: IntoIterator<Item = K>>(&mut self, iter: T) {
        for key in iter {
            self.add(key);
        }
    }
}

/// Traversal in fastutil's iterator order, without removal.
pub struct Iter<'a, K: OpenKey> {
    keys: &'a [K],
    pos: usize,
    remaining: usize,
    zero_pending: bool,
}

impl<K: OpenKey> Iterator for Iter<'_, K> {
    type Item = K;

    fn next(&mut self) -> Option<K> {
        if self.remaining == 0 {
            return None;
        }
        self.remaining -= 1;
        if self.zero_pending {
            self.zero_pending = false;
            return Some(K::ZERO);
        }
        loop {
            self.pos -= 1;
            let key = self.keys[self.pos];
            if key != K::ZERO {
                return Some(key);
            }
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}

impl<K: OpenKey> ExactSizeIterator for Iter<'_, K> {}
impl<K: OpenKey> std::iter::FusedIterator for Iter<'_, K> {}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(x: i32, z: i32) -> i64 {
        i64::from(x as u32) | (i64::from(z as u32) << 32)
    }

    fn order(set: &LongOpenHashSet) -> Vec<i64> {
        set.iter().collect()
    }

    // Expected orders were printed by fastutil 8.5.18's LongOpenHashSet iterator.
    #[test]
    fn growth_removal_and_shrink_follow_fastutil_8_5_18() {
        let key = |i: i32| pos(i * 7 - 60, i * 13 - 100);
        let mut set = LongOpenHashSet::default();
        assert!(set.add(0));
        assert!(!set.add(0));
        set.extend((0..40).map(key));
        assert_eq!(set.len(), 41);
        assert_eq!(set.capacity(), 64);
        assert_eq!(
            order(&set),
            [
                0i64,
                1022202216570,
                184683593745,
                1636382539975,
                1357209665700,
                743029342295,
                1078036791425,
                1524713390265,
                1245540515990,
                966367641715,
                21474836476,
                519691042875,
                -257698037799,
                128849018890,
                1748051689685,
                73014444035,
                1413044240555,
                1189705941135,
                -146028888089,
                408021893165,
                631360192585,
                687194767440,
                854698492005,
                463856468020,
                296352743455,
                1692217114830,
                1580547965120,
                798863917150,
                1468878815410,
                910533066860,
                -313532612654,
                -90194313234,
                -425201762364,
                -369367187509,
                240518168600,
                352187318310,
                -34359738379,
                575525617730,
                1133871366280,
                -201863462944,
                1301375090845,
            ]
        );
        for i in (0..40).step_by(2) {
            assert!(set.remove(key(i)));
        }
        assert!(!set.remove(key(0)));
        assert_eq!(
            order(&set),
            [
                0i64,
                1301375090845,
                184683593745,
                1636382539975,
                743029342295,
                1078036791425,
                1524713390265,
                966367641715,
                519691042875,
                -257698037799,
                1748051689685,
                73014444035,
                1413044240555,
                1189705941135,
                408021893165,
                -146028888089,
                631360192585,
                854698492005,
                296352743455,
                -369367187509,
                -34359738379,
            ]
        );
        assert!(set.remove(0));
        for i in (1..40).step_by(2).filter(|i| i % 5 != 0) {
            assert!(set.remove(key(i)));
        }
        assert_eq!(set.capacity(), 32);
        assert_eq!(
            order(&set),
            [1524713390265i64, 966367641715, 408021893165, -146028888089]
        );
    }

    #[test]
    fn chunk_grid_order_matches_fastutil_across_a_rehash() {
        let mut set = LongOpenHashSet::default();
        set.extend((-3..=3).flat_map(|x| (-3..=3).map(move |z| pos(x, z))));
        assert_eq!(
            order(&set),
            [
                0i64,
                -12884901887,
                12884901887,
                8589934589,
                8589934591,
                -8589934589,
                -8589934591,
                -8589934593,
                8589934593,
                -3,
                3,
                17179869182,
                -12884901888,
                12884901888,
                4294967296,
                -4294967296,
                -1,
                1,
                4294967299,
                -4294967299,
                -12884901885,
                12884901885,
                -4294967294,
                17179869181,
                4294967294,
                12884901890,
                8589934592,
                -8589934592,
                17179869183,
                12884901889,
                -8589934590,
                8589934590,
                4294967293,
                -4294967293,
                -8589934594,
                -2,
                2,
                8589934594,
                -4294967295,
                4294967295,
                -4294967297,
                4294967297,
                12884901891,
                8589934595,
                -8589934595,
                -4294967298,
                -12884901886,
                12884901886,
                4294967298,
            ]
        );
    }

    #[test]
    fn clear_keeps_the_table_and_resumes_from_it() {
        let mut set = LongOpenHashSet::default();
        set.extend((0..40).map(i64::from));
        assert_eq!(set.capacity(), 64);
        set.clear();
        assert!(set.is_empty() && !set.contains(0) && set.capacity() == 64);
        set.extend([5, 70, 6]);
        assert_eq!(set.capacity(), 64);
        assert!(set.contains(70) && !set.contains(71));
    }
}
