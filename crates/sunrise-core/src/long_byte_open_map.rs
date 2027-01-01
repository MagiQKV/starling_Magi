//! fastutil 8.5.18 `Long2ByteOpenHashMap`: `DistanceManager`'s natural-spawn chunk map, ported bit for bit.
use crate::long_open_set::{DEFAULT_INITIAL_SIZE, array_size, max_fill, mix_long};

/// `it.unimi.dsi.fastutil.longs.Long2ByteOpenHashMap` with the default load factor.
#[derive(Clone, Debug)]
pub struct Long2ByteOpenHashMap {
    keys: Vec<i64>,
    values: Vec<i8>,
    null_value: i8,
    mask: usize,
    min_n: usize,
    max_fill: usize,
    size: usize,
    contains_null: bool,
    default_return: i8,
}

impl Default for Long2ByteOpenHashMap {
    fn default() -> Self {
        Self::with_expected(DEFAULT_INITIAL_SIZE)
    }
}

impl Long2ByteOpenHashMap {
    /// `new Long2ByteOpenHashMap(expected)`.
    pub fn with_expected(expected: usize) -> Self {
        let n = array_size(expected);
        Self {
            keys: vec![0; n],
            values: vec![0; n],
            null_value: 0,
            mask: n - 1,
            min_n: n,
            max_fill: max_fill(n),
            size: 0,
            contains_null: false,
            default_return: 0,
        }
    }

    /// `defaultReturnValue(byte)`: what `get`, `put` and `remove` return for an absent key.
    pub fn set_default_return_value(&mut self, value: i8) {
        self.default_return = value;
    }

    pub fn default_return_value(&self) -> i8 {
        self.default_return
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

    fn home(&self, key: i64) -> usize {
        mix_long(key) as u32 as usize & self.mask
    }

    fn slot(&self, key: i64) -> usize {
        let mut pos = self.home(key);
        while self.keys[pos] != 0 && self.keys[pos] != key {
            pos = (pos + 1) & self.mask;
        }
        pos
    }

    pub fn contains_key(&self, key: i64) -> bool {
        self.get_if_present(key).is_some()
    }

    /// The value for `key`, or `None` where `get` would return the default.
    pub fn get_if_present(&self, key: i64) -> Option<i8> {
        if key == 0 {
            return self.contains_null.then_some(self.null_value);
        }
        let pos = self.slot(key);
        (self.keys[pos] == key).then(|| self.values[pos])
    }

    /// `get(long)`.
    pub fn get(&self, key: i64) -> i8 {
        self.get_if_present(key).unwrap_or(self.default_return)
    }

    /// `put(long, byte)`: the previous value, or the default return value for a new key.
    pub fn put(&mut self, key: i64, value: i8) -> i8 {
        if key == 0 {
            if self.contains_null {
                return std::mem::replace(&mut self.null_value, value);
            }
            self.contains_null = true;
            self.null_value = value;
        } else {
            let pos = self.slot(key);
            if self.keys[pos] == key {
                return std::mem::replace(&mut self.values[pos], value);
            }
            self.keys[pos] = key;
            self.values[pos] = value;
        }
        let before = self.size;
        self.size += 1;
        if before >= self.max_fill {
            self.rehash(array_size(self.size + 1));
        }
        self.default_return
    }

    /// `remove(long)`: the removed value, or the default return value when absent.
    pub fn remove(&mut self, key: i64) -> i8 {
        let old = if key == 0 {
            if !self.contains_null {
                return self.default_return;
            }
            self.contains_null = false;
            self.null_value
        } else {
            let pos = self.slot(key);
            if self.keys[pos] != key {
                return self.default_return;
            }
            let old = self.values[pos];
            self.shift_keys(pos);
            old
        };
        self.size -= 1;
        if self.keys.len() > self.min_n
            && self.size < self.max_fill / 4
            && self.keys.len() > DEFAULT_INITIAL_SIZE
        {
            self.rehash(self.keys.len() / 2);
        }
        old
    }

    /// Empties the map and keeps the table length, as `clear()` does.
    pub fn clear(&mut self) {
        if self.size == 0 {
            return;
        }
        self.size = 0;
        self.contains_null = false;
        self.keys.fill(0);
    }

    /// `keySet()` order: the zero key first, then the table from its last slot down.
    pub fn iter(&self) -> Iter<'_> {
        Iter {
            map: self,
            pos: self.keys.len(),
            remaining: self.size,
            zero_pending: self.contains_null,
        }
    }

    /// The keys in `keySet().iterator()` order.
    pub fn keys(&self) -> impl ExactSizeIterator<Item = i64> + '_ {
        self.iter().map(|(key, _)| key)
    }

    fn rehash(&mut self, new_n: usize) {
        let mask = new_n - 1;
        let old_keys = std::mem::replace(&mut self.keys, vec![0; new_n]);
        let old_values = std::mem::replace(&mut self.values, vec![0; new_n]);
        self.mask = mask;
        for (&key, &value) in old_keys.iter().zip(&old_values).rev() {
            if key == 0 {
                continue;
            }
            let mut pos = self.home(key);
            while self.keys[pos] != 0 {
                pos = (pos + 1) & mask;
            }
            self.keys[pos] = key;
            self.values[pos] = value;
        }
        self.max_fill = max_fill(new_n);
    }

    fn shift_keys(&mut self, mut pos: usize) {
        loop {
            let last = pos;
            pos = (last + 1) & self.mask;
            loop {
                let current = self.keys[pos];
                if current == 0 {
                    self.keys[last] = 0;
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
                    self.values[last] = self.values[pos];
                    break;
                }
                pos = (pos + 1) & self.mask;
            }
        }
    }
}

/// Entries in fastutil's iterator order, without removal.
pub struct Iter<'a> {
    map: &'a Long2ByteOpenHashMap, // ORDER: DistanceManager.FixedPlayerDistanceChunkTracker.chunks
    pos: usize,
    remaining: usize,
    zero_pending: bool,
}

impl Iterator for Iter<'_> {
    type Item = (i64, i8);

    fn next(&mut self) -> Option<(i64, i8)> {
        if self.remaining == 0 {
            return None;
        }
        self.remaining -= 1;
        if self.zero_pending {
            self.zero_pending = false;
            return Some((0, self.map.null_value));
        }
        loop {
            self.pos -= 1;
            let key = self.map.keys[self.pos];
            if key != 0 {
                return Some((key, self.map.values[self.pos]));
            }
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}

impl ExactSizeIterator for Iter<'_> {}
impl std::iter::FusedIterator for Iter<'_> {}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(x: i32, z: i32) -> i64 {
        i64::from(x as u32) | (i64::from(z as u32) << 32)
    }

    fn key(i: i32) -> i64 {
        pos(i * 3 - 20, 50 - i * 5)
    }

    // Expected orders were printed by fastutil 8.5.18's Long2ByteOpenHashMap with default return value 9.
    #[test]
    fn put_remove_and_shrink_follow_fastutil_8_5_18() {
        let mut map = Long2ByteOpenHashMap::default();
        map.set_default_return_value(9);
        for i in 0..30 {
            assert_eq!(map.put(key(i), (i % 7) as i8), 9);
        }
        assert_eq!(map.put(0, 4), 9);
        assert_eq!(map.capacity(), 64);
        assert_eq!(
            map.iter().collect::<Vec<_>>(),
            [
                (0i64, 4i8),
                (64424509441, 0),
                (-42949672944, 5),
                (-365072220099, 6),
                (154618822645, 3),
                (-193273528283, 5),
                (-236223201237, 0),
                (10, 3),
                (-128849018852, 2),
                (-300647710668, 3),
                (176093659122, 2),
                (-322122547145, 4),
                (111669149691, 5),
                (-408021893053, 1),
                (-343597383622, 5),
                (-279172874191, 2),
                (21474836487, 2),
                (90194313214, 6),
                (-85899345898, 0),
                (-214748364760, 6),
                (197568495599, 1),
                (-150323855329, 3),
                (-171798691806, 4),
                (-257698037714, 1),
                (-386547056576, 0),
                (42949672964, 1),
                (-21474836467, 4),
                (219043332076, 0),
                (133143986168, 4),
                (-64424509421, 6),
                (-107374182375, 1),
            ]
        );
        assert_eq!(map.get(key(0)), 0);
        assert_eq!(map.get(pos(1, 1)), 9);
        assert_eq!(map.put(key(1), 6), 1);
        assert_eq!(map.put(pos(5, 5), 1), 9);
        assert_eq!(map.remove(key(2)), 2);
        assert_eq!(map.remove(pos(99, 99)), 9);
        for i in (0..30).step_by(2) {
            map.remove(key(i));
        }
        assert_eq!(
            map.keys().collect::<Vec<_>>(),
            [
                0i64,
                64424509441,
                -365072220099,
                154618822645,
                -193273528283,
                -236223201237,
                -322122547145,
                111669149691,
                -408021893053,
                21474836485,
                -279172874191,
                21474836487,
                197568495599,
                -150323855329,
                -21474836467,
                -64424509421,
                -107374182375,
            ]
        );
        for i in 1..30 {
            map.remove(key(i));
        }
        assert_eq!(map.remove(0), 4);
        assert_eq!(map.keys().collect::<Vec<_>>(), [21474836485i64]);
        assert_eq!((map.len(), map.capacity()), (1, 32));
    }

    #[test]
    fn the_zero_key_is_kept_outside_the_table() {
        let mut map = Long2ByteOpenHashMap::default();
        assert_eq!(map.get_if_present(0), None);
        assert_eq!(map.put(0, 3), 0);
        assert_eq!(map.put(0, 5), 3);
        assert!(map.contains_key(0) && !map.contains_key(1));
        map.clear();
        assert!(map.is_empty() && !map.contains_key(0));
    }
}
