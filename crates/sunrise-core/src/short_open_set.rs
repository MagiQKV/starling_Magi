//! fastutil 8.5.18 `ShortOpenHashSet`: `ChunkHolder`'s per-section changed-position set.
use crate::long_open_set::{OpenHashSet, OpenKey, mix_int};

impl OpenKey for i16 {
    const ZERO: Self = 0;
    fn mix(self) -> i32 {
        mix_int(i32::from(self))
    }
}

/// `it.unimi.dsi.fastutil.shorts.ShortOpenHashSet`.
pub type ShortOpenHashSet = OpenHashSet<i16>;

#[cfg(test)]
mod tests {
    use super::*;

    const KEYS: [i16; 32] = [
        4095, 0, 17, 300, 5, 4000, -1, -32768, 1234, 77, 2048, 513, 1024, 9, 2, 3, 100, 101, 102,
        999, 1500, 2500, 3500, 31, 32, 33, 34, 35, 36, 37, 38, 39,
    ];

    fn order(set: &ShortOpenHashSet) -> Vec<i16> {
        set.iter().collect()
    }

    // Expected orders were printed by fastutil 8.5.18's ShortOpenHashSet iterator.
    #[test]
    fn growth_removal_and_shrink_follow_fastutil_8_5_18() {
        let mut set = ShortOpenHashSet::default();
        set.extend(KEYS);
        assert_eq!(set.capacity(), 64);
        assert_eq!(
            order(&set),
            [
                0i16, 33, 37, 3500, 9, 1500, 100, 4000, 102, 1234, 17, 1024, 4095, 2500, -32768,
                35, 101, 39, 2, 513, 999, 300, -1, 31, 32, 2048, 3, 34, 38, 77, 36, 5,
            ]
        );
        for key in KEYS.into_iter().step_by(3) {
            assert!(set.remove(key));
        }
        assert_eq!(
            order(&set),
            [
                0i16, 33, 37, 3500, 9, 1500, 100, 4000, 1234, 17, -32768, 101, 39, 2, 513, 999, 31,
                2048, 34, 36, 5,
            ]
        );
        for key in &KEYS[1..KEYS.len() - 6] {
            set.remove(*key);
        }
        assert_eq!(order(&set), [39i16, 37, 34, 36]);
        assert_eq!(set.capacity(), 32);
    }

    #[test]
    fn a_negative_key_hashes_from_its_sign_extended_int() {
        let mut set = ShortOpenHashSet::default();
        set.extend([-1, 1, -2]);
        assert!(set.contains(-1) && set.contains(-2) && !set.contains(2));
        assert_eq!(set.len(), 3);
    }
}
