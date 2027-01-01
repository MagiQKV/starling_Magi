use smallvec::SmallVec;

pub const DEFAULT_INITIAL_SIZE: usize = 16;
pub const DEFAULT_LOAD_FACTOR: f32 = 0.75;

#[inline]
pub const fn fastutil_mix_u32(k: u32) -> u32 {
    let h = k.wrapping_mul(0x9E37_79B9);
    h ^ (h >> 16)
}

#[inline]
pub fn fastutil_array_size(expected: usize, load_factor: f32) -> usize {
    let wanted = (expected as f64 / f64::from(load_factor)).ceil() as usize;
    wanted.max(2).next_power_of_two()
}

#[inline]
pub fn fastutil_max_fill(n: usize, load_factor: f32) -> usize {
    ((n as f64 * f64::from(load_factor)).ceil() as usize).min(n - 1)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RehashBackup {
    old_key: Box<[u32]>,
    old_n: usize,
    old_mask: usize,
    old_max_fill: usize,
    old_size: usize,
    old_contains_null_key: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrackerMapUndo<V> {
    Replaced {
        key: u32,
        slot: usize,
        old_value: V,
    },
    Inserted {
        key: u32,
        slot: usize,
    },
    InsertedWithGrow {
        key: u32,
        backup: RehashBackup,
    },
    RemovedNull {
        value: V,
    },
    Removed {
        key: u32,
        value: V,
        slot: usize,
        shifts: SmallVec<[(u32, u32); 4]>,
    },
    RemovedWithShrink {
        key: u32,
        value: V,
        backup: RehashBackup,
    },
}

impl<V> TrackerMapUndo<V> {
    pub fn replaced_value(&self) -> Option<&V> {
        match self {
            Self::Replaced { old_value, .. } => Some(old_value),
            _ => None,
        }
    }

    pub fn removed_value(&self) -> Option<&V> {
        match self {
            Self::RemovedNull { value }
            | Self::Removed { value, .. }
            | Self::RemovedWithShrink { value, .. } => Some(value),
            _ => None,
        }
    }
}

// Fastutil 8.5.18 Int2ObjectOpenHashMap port: key/value arrays have length n + 1 with null key (0) at index n.
#[derive(Clone, Debug, PartialEq)]
pub struct TrackerMap<V> {
    key: Box<[u32]>,
    value: Box<[Option<V>]>,
    n: usize,
    mask: usize,
    max_fill: usize,
    min_n: usize,
    size: usize,
    contains_null_key: bool,
    f: f32,
}

impl<V> Default for TrackerMap<V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V> TrackerMap<V> {
    pub fn new() -> Self {
        Self::with_expected(DEFAULT_INITIAL_SIZE, DEFAULT_LOAD_FACTOR)
    }

    pub fn with_expected(expected: usize, load_factor: f32) -> Self {
        assert!(
            load_factor > 0.0 && load_factor < 1.0 && load_factor.is_finite(),
            "load factor must be in (0, 1)"
        );
        let n = fastutil_array_size(expected, load_factor);
        let max_fill = fastutil_max_fill(n, load_factor);
        Self {
            key: vec![0; n + 1].into_boxed_slice(),
            value: (0..=n).map(|_| None).collect::<Vec<_>>().into_boxed_slice(),
            n,
            mask: n - 1,
            max_fill,
            min_n: n,
            size: 0,
            contains_null_key: false,
            f: load_factor,
        }
    }

    pub const fn len(&self) -> usize {
        self.size
    }

    pub const fn is_empty(&self) -> bool {
        self.size == 0
    }

    pub const fn table_len(&self) -> usize {
        self.n
    }

    pub const fn min_table_len(&self) -> usize {
        self.min_n
    }

    pub const fn max_fill(&self) -> usize {
        self.max_fill
    }

    pub const fn mask(&self) -> usize {
        self.mask
    }

    pub const fn contains_null_key(&self) -> bool {
        self.contains_null_key
    }

    pub fn raw_keys(&self) -> &[u32] {
        &self.key
    }

    pub fn contains_key(&self, key: u32) -> bool {
        self.find_slot(key).is_some()
    }

    pub fn get(&self, key: u32) -> Option<&V> {
        let pos = self.find_slot(key)?;
        self.value[pos].as_ref()
    }

    pub fn get_mut(&mut self, key: u32) -> Option<&mut V> {
        let pos = self.find_slot(key)?;
        self.value[pos].as_mut()
    }

    pub fn insert(&mut self, key: u32, value: V) -> Option<V> {
        let (pos, existed) = self.find_for_insert(key);
        if existed {
            return self.value[pos].replace(value);
        }
        if key == 0 {
            self.contains_null_key = true;
            self.value[self.n] = Some(value);
        } else {
            self.key[pos] = key;
            self.value[pos] = Some(value);
        }
        let old_size = self.size;
        self.size += 1;
        if old_size >= self.max_fill {
            let new_n = fastutil_array_size(self.size + 1, self.f);
            self.rehash_returning_old_key(new_n);
        }
        None
    }

    pub fn remove(&mut self, key: u32) -> Option<V> {
        let old = if key == 0 {
            if !self.contains_null_key {
                return None;
            }
            self.contains_null_key = false;
            self.size -= 1;
            self.value[self.n].take()
        } else {
            let pos = self.find_non_null(key)?;
            let old = self.value[pos].take();
            self.size -= 1;
            self.shift_keys(pos, None);
            old
        };
        if self.n > self.min_n && self.size < self.max_fill / 4 && self.n > DEFAULT_INITIAL_SIZE {
            self.rehash_returning_old_key(self.n / 2);
        }
        old
    }

    pub fn insert_journaled(&mut self, key: u32, value: V) -> TrackerMapUndo<V> {
        let (pos, existed) = self.find_for_insert(key);
        if existed {
            let old_value = self.value[pos]
                .replace(value)
                .expect("occupied fastutil slot must hold a value");
            return TrackerMapUndo::Replaced {
                key,
                slot: pos,
                old_value,
            };
        }
        let old_n = self.n;
        let old_mask = self.mask;
        let old_max_fill = self.max_fill;
        let old_size = self.size;
        let old_contains_null_key = self.contains_null_key;
        if key == 0 {
            self.contains_null_key = true;
            self.value[self.n] = Some(value);
        } else {
            self.key[pos] = key;
            self.value[pos] = Some(value);
        }
        self.size += 1;
        if old_size >= self.max_fill {
            let new_n = fastutil_array_size(self.size + 1, self.f);
            let mut old_key = self.rehash_returning_old_key(new_n);
            if key != 0 {
                old_key[pos] = 0;
            }
            TrackerMapUndo::InsertedWithGrow {
                key,
                backup: RehashBackup {
                    old_key,
                    old_n,
                    old_mask,
                    old_max_fill,
                    old_size,
                    old_contains_null_key,
                },
            }
        } else {
            TrackerMapUndo::Inserted { key, slot: pos }
        }
    }

    pub fn remove_journaled(&mut self, key: u32) -> Option<TrackerMapUndo<V>> {
        let pos = self.find_slot(key)?;
        let will_shrink = self.n > self.min_n
            && (self.size - 1) < self.max_fill / 4
            && self.n > DEFAULT_INITIAL_SIZE;
        if will_shrink {
            let backup = RehashBackup {
                old_key: self.key.clone(),
                old_n: self.n,
                old_mask: self.mask,
                old_max_fill: self.max_fill,
                old_size: self.size,
                old_contains_null_key: self.contains_null_key,
            };
            let value = self.value[pos]
                .take()
                .expect("occupied fastutil slot must hold a value");
            if key == 0 {
                self.contains_null_key = false;
            } else {
                self.shift_keys(pos, None);
            }
            self.size -= 1;
            self.rehash_returning_old_key(self.n / 2);
            return Some(TrackerMapUndo::RemovedWithShrink { key, value, backup });
        }
        let value = self.value[pos]
            .take()
            .expect("occupied fastutil slot must hold a value");
        self.size -= 1;
        if key == 0 {
            self.contains_null_key = false;
            Some(TrackerMapUndo::RemovedNull { value })
        } else {
            let mut shifts = SmallVec::new();
            self.shift_keys(pos, Some(&mut shifts));
            Some(TrackerMapUndo::Removed {
                key,
                value,
                slot: pos,
                shifts,
            })
        }
    }

    pub fn apply_undo(&mut self, undo: TrackerMapUndo<V>) {
        match undo {
            TrackerMapUndo::Replaced {
                slot, old_value, ..
            } => {
                self.value[slot] = Some(old_value);
            }
            TrackerMapUndo::Inserted { key, slot } => {
                if key == 0 {
                    self.contains_null_key = false;
                    self.value[self.n] = None;
                } else {
                    self.key[slot] = 0;
                    self.value[slot] = None;
                }
                self.size -= 1;
            }
            TrackerMapUndo::InsertedWithGrow { key, backup } => {
                if key == 0 {
                    self.contains_null_key = false;
                    self.value[self.n] = None;
                } else if let Some(pos) = self.find_non_null(key) {
                    self.key[pos] = 0;
                    self.value[pos] = None;
                }
                self.restore_from_backup(backup, None);
            }
            TrackerMapUndo::RemovedNull { value } => {
                self.contains_null_key = true;
                self.value[self.n] = Some(value);
                self.size += 1;
            }
            TrackerMapUndo::Removed {
                key,
                value,
                slot,
                shifts,
            } => {
                for &(dst, src) in shifts.iter().rev() {
                    let (d, s) = (dst as usize, src as usize);
                    self.key[s] = self.key[d];
                    self.value[s] = self.value[d].take();
                }
                self.key[slot] = key;
                self.value[slot] = Some(value);
                self.size += 1;
            }
            TrackerMapUndo::RemovedWithShrink { key, value, backup } => {
                self.restore_from_backup(backup, Some((key, value)));
            }
        }
    }

    pub fn clear(&mut self) {
        if self.size == 0 {
            return;
        }
        self.size = 0;
        self.contains_null_key = false;
        self.key.fill(0);
        for slot in &mut self.value {
            *slot = None;
        }
    }

    pub fn iter(&self) -> TrackerMapIter<'_, V> {
        let (table_vals, null_slice) = self.value.split_at(self.n);
        let null = if self.contains_null_key {
            null_slice[0].as_ref()
        } else {
            None
        };
        TrackerMapIter {
            null,
            iter: self.key[..self.n].iter().zip(table_vals.iter()).rev(),
        }
    }

    pub fn iter_mut(&mut self) -> TrackerMapIterMut<'_, V> {
        let (table_vals, null_slice) = self.value.split_at_mut(self.n);
        let null = if self.contains_null_key {
            null_slice[0].as_mut()
        } else {
            None
        };
        TrackerMapIterMut {
            null,
            iter: self.key[..self.n].iter().zip(table_vals.iter_mut()).rev(),
        }
    }

    pub fn keys(&self) -> impl Iterator<Item = u32> + '_ {
        self.iter().map(|(k, _)| k)
    }

    pub fn values(&self) -> impl Iterator<Item = &V> + '_ {
        self.iter().map(|(_, v)| v)
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut V> + '_ {
        self.iter_mut().map(|(_, v)| v)
    }

    fn find_slot(&self, key: u32) -> Option<usize> {
        if key == 0 {
            self.contains_null_key.then_some(self.n)
        } else {
            self.find_non_null(key)
        }
    }

    fn find_non_null(&self, key: u32) -> Option<usize> {
        let mut pos = (fastutil_mix_u32(key) as usize) & self.mask;
        loop {
            let curr = self.key[pos];
            if curr == 0 {
                return None;
            }
            if curr == key {
                return Some(pos);
            }
            pos = (pos + 1) & self.mask;
        }
    }

    fn find_for_insert(&self, key: u32) -> (usize, bool) {
        if key == 0 {
            return (self.n, self.contains_null_key);
        }
        let mut pos = (fastutil_mix_u32(key) as usize) & self.mask;
        loop {
            let curr = self.key[pos];
            if curr == 0 {
                return (pos, false);
            }
            if curr == key {
                return (pos, true);
            }
            pos = (pos + 1) & self.mask;
        }
    }

    fn shift_keys(&mut self, mut pos: usize, mut log: Option<&mut SmallVec<[(u32, u32); 4]>>) {
        let mask = self.mask;
        loop {
            let last = pos;
            pos = (last + 1) & mask;
            let curr = loop {
                let k = self.key[pos];
                if k == 0 {
                    self.key[last] = 0;
                    self.value[last] = None;
                    return;
                }
                let slot = (fastutil_mix_u32(k) as usize) & mask;
                let stop = if last <= pos {
                    last >= slot || slot > pos
                } else {
                    last >= slot && slot > pos
                };
                if stop {
                    break k;
                }
                pos = (pos + 1) & mask;
            };
            if let Some(ref mut shifts) = log {
                shifts.push((last as u32, pos as u32));
            }
            self.key[last] = curr;
            self.value[last] = self.value[pos].take();
        }
    }

    // Fastutil 8.5.18 rehash reinserts non-null keys from n - 1 down to 0 so probing collisions match verbatim.
    fn rehash_returning_old_key(&mut self, new_n: usize) -> Box<[u32]> {
        let old_n = self.n;
        let old_key = std::mem::replace(&mut self.key, vec![0; new_n + 1].into_boxed_slice());
        let mut old_value = std::mem::replace(
            &mut self.value,
            (0..=new_n)
                .map(|_| None)
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        );
        let mask = new_n - 1;
        for i in (0..old_n).rev() {
            let k = old_key[i];
            if k == 0 {
                continue;
            }
            let mut pos = (fastutil_mix_u32(k) as usize) & mask;
            while self.key[pos] != 0 {
                pos = (pos + 1) & mask;
            }
            self.key[pos] = k;
            self.value[pos] = old_value[i].take();
        }
        self.value[new_n] = old_value[old_n].take();
        self.n = new_n;
        self.mask = mask;
        self.max_fill = fastutil_max_fill(new_n, self.f);
        old_key
    }

    fn restore_from_backup(&mut self, backup: RehashBackup, restored_entry: Option<(u32, V)>) {
        let RehashBackup {
            old_key,
            old_n,
            old_mask,
            old_max_fill,
            old_size,
            old_contains_null_key,
        } = backup;
        let mut restored_value: Box<[Option<V>]> = (0..=old_n)
            .map(|_| None)
            .collect::<Vec<_>>()
            .into_boxed_slice();
        if self.contains_null_key {
            restored_value[old_n] = self.value[self.n].take();
        }
        for i in 0..self.n {
            let k = self.key[i];
            if k == 0 {
                continue;
            }
            let p = locate_in_key_table(&old_key, old_mask, k);
            restored_value[p] = self.value[i].take();
        }
        if let Some((k, v)) = restored_entry {
            if k == 0 {
                restored_value[old_n] = Some(v);
            } else {
                let p = locate_in_key_table(&old_key, old_mask, k);
                restored_value[p] = Some(v);
            }
        }
        self.key = old_key;
        self.value = restored_value;
        self.n = old_n;
        self.mask = old_mask;
        self.max_fill = old_max_fill;
        self.size = old_size;
        self.contains_null_key = old_contains_null_key;
    }
}

fn locate_in_key_table(keys: &[u32], mask: usize, key: u32) -> usize {
    let mut pos = (fastutil_mix_u32(key) as usize) & mask;
    loop {
        if keys[pos] == key {
            return pos;
        }
        pos = (pos + 1) & mask;
    }
}

pub struct TrackerMapIter<'a, V> {
    null: Option<&'a V>,
    iter:
        std::iter::Rev<std::iter::Zip<std::slice::Iter<'a, u32>, std::slice::Iter<'a, Option<V>>>>,
}

impl<'a, V> Iterator for TrackerMapIter<'a, V> {
    type Item = (u32, &'a V);

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(v) = self.null.take() {
            return Some((0, v));
        }
        for (&k, slot) in self.iter.by_ref() {
            if k != 0
                && let Some(v) = slot.as_ref()
            {
                return Some((k, v));
            }
        }
        None
    }
}

pub struct TrackerMapIterMut<'a, V> {
    null: Option<&'a mut V>,
    iter: std::iter::Rev<
        std::iter::Zip<std::slice::Iter<'a, u32>, std::slice::IterMut<'a, Option<V>>>,
    >,
}

impl<'a, V> Iterator for TrackerMapIterMut<'a, V> {
    type Item = (u32, &'a mut V);

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(v) = self.null.take() {
            return Some((0, v));
        }
        for (&k, slot) in self.iter.by_ref() {
            if k != 0
                && let Some(v) = slot.as_mut()
            {
                return Some((k, v));
            }
        }
        None
    }
}
