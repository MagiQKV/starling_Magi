use crate::game::{CommonLevel, Dim};
use std::hash::{Hash, Hasher};

/// One logical storage lifetime of a level: its dimension and the `CommonLevel::instance_id` of that lifetime.
#[derive(Clone, Copy, Debug)]
pub struct LevelKey {
    pub dim: Dim,
    pub instance: u64,
}

impl PartialEq for LevelKey {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.instance == other.instance
    }
}

impl Eq for LevelKey {}

impl Hash for LevelKey {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.instance.hash(state);
    }
}

impl LevelKey {
    #[inline]
    pub fn of(level: &CommonLevel) -> Self {
        Self {
            dim: level.dim(),
            instance: level.instance_id(),
        }
    }

    #[inline]
    pub fn dim(self) -> Dim {
        self.dim
    }

    #[inline]
    pub fn instance(self) -> u64 {
        self.instance
    }
}
