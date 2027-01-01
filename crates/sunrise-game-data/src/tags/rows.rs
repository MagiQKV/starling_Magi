//! The row maps one registry generation binds: ids to rows, and entity type keys to rows.
use mod_vocab::EntityTypeKey;
use sunrise_core::fast_hash::FxHashMap;
use sunrise_core::identifier::Identifier;
use sunrise_world::rows::{EntityTypeRow, RowRegistry};

/// The registries a generation binds, in `RowRegistry` order.
pub(super) const REGISTRIES: [RowRegistry; 4] = [
    RowRegistry::ENTITY_TYPE,
    RowRegistry::DAMAGE_TYPE,
    RowRegistry::BLOCK,
    RowRegistry::ITEM,
];

pub(super) fn slot_of(registry: RowRegistry) -> Option<usize> {
    let slot = usize::from(registry.0);
    (slot < REGISTRIES.len()).then_some(slot)
}

/// A set of rows of one registry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowBits(Vec<u64>);

impl RowBits {
    pub fn insert(&mut self, row: u32) {
        let word = (row / 64) as usize;
        if self.0.len() <= word {
            self.0.resize(word + 1, 0);
        }
        self.0[word] |= 1 << (row % 64);
    }

    #[inline]
    pub fn contains(&self, row: u32) -> bool {
        self.0
            .get((row / 64) as usize)
            .is_some_and(|word| word & (1 << (row % 64)) != 0)
    }
}

/// The ids of one registry generation and the row each one holds there.
#[derive(Clone, Debug, Default)]
pub struct RowMap {
    // LOOKUP
    by_id: FxHashMap<Box<str>, u32>,
    by_row: Box<[Option<Identifier>]>,
}

impl RowMap {
    pub(super) fn bind(ids: &[Identifier], row_of: impl Fn(&Identifier) -> Option<u32>) -> Self {
        let mut by_id = FxHashMap::default(); // LOOKUP
        let mut by_row: Vec<Option<Identifier>> = Vec::new();
        for id in ids {
            let Some(row) = row_of(id) else {
                continue;
            };
            by_id.insert(id.as_str().into(), row);
            let slot = row as usize;
            if by_row.len() <= slot {
                by_row.resize(slot + 1, None);
            }
            by_row[slot] = Some(id.clone());
        }
        Self {
            by_id,
            by_row: by_row.into(),
        }
    }

    pub fn row(&self, id: &str) -> Option<u32> {
        self.by_id.get(id).copied()
    }

    /// The id bound at `row` by the same `bind` as [`Self::row`].
    pub fn id(&self, row: u32) -> Option<&Identifier> {
        self.by_row.get(row as usize)?.as_ref()
    }

    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }
}

/// Every row map of one generation, so a modded or remote registry order never shifts a tag answer.
#[derive(Clone, Debug, Default)]
pub struct RegistryRowMaps {
    maps: [RowMap; 4],
    // LOOKUP
    entity_keys: FxHashMap<EntityTypeKey, EntityTypeRow>,
}

impl RegistryRowMaps {
    pub(super) fn new(
        maps: [RowMap; 4],
        entity_keys: FxHashMap<EntityTypeKey, EntityTypeRow>, // LOOKUP
    ) -> Self {
        Self { maps, entity_keys }
    }

    pub fn map(&self, registry: RowRegistry) -> Option<&RowMap> {
        self.maps.get(slot_of(registry)?)
    }

    pub fn row(&self, registry: RowRegistry, id: &str) -> Option<u32> {
        self.map(registry)?.row(id)
    }

    pub fn id_of(&self, registry: RowRegistry, row: u32) -> Option<&Identifier> {
        self.map(registry)?.id(row)
    }

    pub fn entity_row(&self, key: EntityTypeKey) -> Option<EntityTypeRow> {
        self.entity_keys.get(&key).copied()
    }
}
