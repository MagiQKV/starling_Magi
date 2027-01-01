//! One binding of tag membership to registry rows: built once per data load, `/reload` or tag update.
use super::rows::{REGISTRIES, RegistryRowMaps, RowBits, RowMap, slot_of};
use super::{BlockTag, DamageTypeTag, EntityTypeTag, GeneratedTag, ItemTag};
use mod_vocab::EntityTypeKey;
use std::marker::PhantomData;
use sunrise_core::fast_hash::FxHashMap;
use sunrise_core::identifier::Identifier;
use sunrise_world::rows::{DamageTypeRow, EntityTypeRow, RegistryRows, RowRegistry, TagMembership};

/// The ids one registry holds and its flattened tag membership, as a data load or a tag update gives them.
#[derive(Clone, Debug, Default)]
pub struct RegistrySource {
    pub ids: Vec<Identifier>,
    pub tags: Vec<(Identifier, Vec<Identifier>)>,
}

/// Everything [`TagGeneration::bind`] reads besides the registries' own rows.
#[derive(Clone, Debug, Default)]
pub struct TagSources {
    pub entity_type: RegistrySource,
    pub damage_type: RegistrySource,
    pub block: RegistrySource,
    pub item: RegistrySource,
    /// The loaded entity type each registered key stands for.
    pub entity_keys: Vec<(EntityTypeKey, Identifier)>,
}

impl TagSources {
    /// Every load-owned entity type key and the id it stands for, so `entity_row` follows each generation's rows.
    pub fn registered_entity_keys() -> Vec<(EntityTypeKey, Identifier)> {
        mod_vocab::__private::entity_type_keys()
            .into_iter()
            .filter_map(|key| {
                let name = mod_vocab::__private::entity_type_key_id(key)?;
                Some((key, Identifier::parse(&name).ok()?))
            })
            .collect()
    }

    pub fn registry(&self, registry: RowRegistry) -> Option<&RegistrySource> {
        Some(match registry {
            RowRegistry::ENTITY_TYPE => &self.entity_type,
            RowRegistry::DAMAGE_TYPE => &self.damage_type,
            RowRegistry::BLOCK => &self.block,
            RowRegistry::ITEM => &self.item,
            _ => return None,
        })
    }
}

fn row_bits(members: &[Identifier], rows: &RowMap) -> RowBits {
    let mut bits = RowBits::default();
    for row in members.iter().filter_map(|id| rows.row(id.as_str())) {
        bits.insert(row);
    }
    bits
}

/// The membership of every vanilla tag of one registry, one row set per generated key.
#[derive(Clone, Debug)]
pub struct TagBits<T> {
    bits: Vec<RowBits>,
    keys: PhantomData<fn() -> T>,
}

impl<T: GeneratedTag> TagBits<T> {
    fn bind(source: &RegistrySource, rows: &RowMap) -> Self {
        // LOOKUP
        let by_name: FxHashMap<&str, &[Identifier]> = source
            .tags
            .iter()
            .map(|(name, members)| (name.as_str(), members.as_slice()))
            .collect();
        let bits = T::ALL
            .iter()
            .map(|tag| row_bits(by_name.get(tag.id()).copied().unwrap_or_default(), rows))
            .collect();
        Self {
            bits,
            keys: PhantomData,
        }
    }

    #[inline]
    pub fn has(&self, tag: T, row: u32) -> bool {
        self.bits
            .get(tag.index())
            .is_some_and(|bits| bits.contains(row))
    }
}

#[derive(Clone, Debug)]
struct NamedTag {
    bits: RowBits,
    members: Box<[Identifier]>,
}

/// Every tag of every registry by name: pack, modded and remote tags beside the vanilla ones.
#[derive(Clone, Debug, Default)]
pub struct NamedTags {
    // LOOKUP
    by_registry: [FxHashMap<Box<str>, NamedTag>; 4],
}

impl NamedTags {
    fn bind(sources: &TagSources, rows: &RegistryRowMaps) -> Self {
        let mut named = Self::default();
        for registry in REGISTRIES {
            let (Some(source), Some(map), Some(index)) = (
                sources.registry(registry),
                rows.map(registry),
                slot_of(registry),
            ) else {
                continue;
            };
            named.by_registry[index] = source
                .tags
                .iter()
                .map(|(tag, members)| {
                    let named = NamedTag {
                        bits: row_bits(members, map),
                        members: members.as_slice().into(),
                    };
                    (tag.as_str().into(), named)
                })
                .collect();
        }
        named
    }

    pub fn contains(&self, registry: RowRegistry, tag: &str, row: u32) -> bool {
        slot_of(registry)
            .and_then(|index| self.by_registry[index].get(tag))
            .is_some_and(|named| named.bits.contains(row))
    }

    /// The tag's members as its data listed them.
    pub fn members(&self, registry: RowRegistry, tag: &str) -> TagMembership<'_> {
        let Some(index) = slot_of(registry) else {
            return TagMembership::Unavailable;
        };
        self.by_registry[index]
            .get(tag)
            .map_or(TagMembership::Missing, |named| {
                TagMembership::Members(&named.members)
            })
    }
}

/// Registry rows given entry by entry: a data load's registry orders, or the network ids a server synced.
#[derive(Default)]
struct RowTable {
    // LOOKUP
    by_entry: FxHashMap<(RowRegistry, Box<str>), u32>,
}

impl RegistryRows for RowTable {
    fn row(&self, registry: RowRegistry, id: &Identifier) -> Option<u32> {
        self.by_entry
            .get(&(registry, Box::from(id.as_str())))
            .copied()
    }

    fn has_tag(&self, _: RowRegistry, _: &Identifier, _: u32) -> bool {
        false
    }
}

/// The tag binding of one data generation: nothing caches a row across a rebind, `bind` rebuilds every bitset.
#[derive(Clone, Debug)]
pub struct TagGeneration {
    rows: RegistryRowMaps,
    entity: TagBits<EntityTypeTag>,
    damage: TagBits<DamageTypeTag>,
    item: TagBits<ItemTag>,
    block: TagBits<BlockTag>,
    named: NamedTags,
}

impl TagGeneration {
    /// Rows come from `registries`; `tags` names the ids to ask for and what each tag holds.
    pub fn bind(registries: &dyn RegistryRows, tags: &TagSources) -> Self {
        let map_of = |registry: RowRegistry| {
            let ids = tags
                .registry(registry)
                .map_or(&[][..], |s| s.ids.as_slice());
            RowMap::bind(ids, |id| registries.row(registry, id))
        };
        let maps = REGISTRIES.map(map_of);
        let entity_keys = tags
            .entity_keys
            .iter()
            .filter_map(|(key, id)| {
                let row = registries.row(RowRegistry::ENTITY_TYPE, id)?;
                Some((*key, EntityTypeRow(row)))
            })
            .collect();
        let rows = RegistryRowMaps::new(maps, entity_keys);
        let none = RowMap::default();
        let map = |registry| rows.map(registry).unwrap_or(&none);
        Self {
            entity: TagBits::bind(&tags.entity_type, map(RowRegistry::ENTITY_TYPE)),
            damage: TagBits::bind(&tags.damage_type, map(RowRegistry::DAMAGE_TYPE)),
            item: TagBits::bind(&tags.item, map(RowRegistry::ITEM)),
            block: TagBits::bind(&tags.block, map(RowRegistry::BLOCK)),
            named: NamedTags::bind(tags, &rows),
            rows,
        }
    }

    /// [`Self::bind`] over rows given entry by entry, as `(registry, id, row)`.
    pub fn bind_with_rows<'a>(
        rows: impl IntoIterator<Item = (RowRegistry, &'a str, u32)>,
        tags: &TagSources,
    ) -> Self {
        let mut table = RowTable::default();
        for (registry, id, row) in rows {
            table.by_entry.insert((registry, Box::from(id)), row);
        }
        Self::bind(&table, tags)
    }

    pub fn rows(&self) -> &RegistryRowMaps {
        &self.rows
    }

    pub fn entity_row(&self, key: EntityTypeKey) -> Option<EntityTypeRow> {
        self.rows.entity_row(key)
    }

    pub fn damage_row(&self, id: &Identifier) -> Option<DamageTypeRow> {
        self.damage_row_of(id.as_str())
    }

    /// [`Self::damage_row`] for an id held as text, with no identifier to build.
    pub fn damage_row_of(&self, id: &str) -> Option<DamageTypeRow> {
        self.rows
            .row(RowRegistry::DAMAGE_TYPE, id)
            .map(DamageTypeRow)
    }

    #[inline]
    pub fn entity_has(&self, tag: EntityTypeTag, row: EntityTypeRow) -> bool {
        self.entity.has(tag, row.0)
    }

    #[inline]
    pub fn damage_has(&self, tag: DamageTypeTag, row: DamageTypeRow) -> bool {
        self.damage.has(tag, row.0)
    }

    pub fn item_has(&self, tag: ItemTag, row: sunrise_world::rows::ItemRow) -> bool {
        self.item.has(tag, row.0)
    }

    pub fn block_has(&self, tag: BlockTag, row: sunrise_world::rows::BlockRow) -> bool {
        self.block.has(tag, row.0)
    }

    pub fn named(&self, registry: RowRegistry, tag: &Identifier, row: u32) -> bool {
        self.named.contains(registry, tag.as_str(), row)
    }
}

impl RegistryRows for TagGeneration {
    fn row(&self, registry: RowRegistry, id: &Identifier) -> Option<u32> {
        self.rows.row(registry, id.as_str())
    }

    fn has_tag(&self, registry: RowRegistry, tag: &Identifier, row: u32) -> bool {
        self.named(registry, tag, row)
    }

    fn tag_members(&self, registry: RowRegistry, tag: &Identifier) -> TagMembership<'_> {
        self.named.members(registry, tag.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Order(Vec<&'static str>);

    impl RegistryRows for Order {
        fn row(&self, registry: RowRegistry, id: &Identifier) -> Option<u32> {
            if registry != RowRegistry::ENTITY_TYPE && registry != RowRegistry::DAMAGE_TYPE {
                return None;
            }
            self.0
                .iter()
                .position(|name| *name == id.as_str())
                .map(|row| row as u32)
        }
        fn has_tag(&self, _: RowRegistry, _: &Identifier, _: u32) -> bool {
            false
        }
    }

    fn id(text: &str) -> Identifier {
        Identifier::parse(text).unwrap()
    }

    fn sources(order: &[&'static str]) -> TagSources {
        let ids = |names: &[&str]| names.iter().map(|n| id(n)).collect::<Vec<_>>();
        TagSources {
            entity_type: RegistrySource {
                ids: ids(order),
                tags: vec![(
                    id("minecraft:raiders"),
                    ids(&["minecraft:pillager", "test:illusioner"]),
                )],
            },
            damage_type: RegistrySource {
                ids: ids(&["minecraft:freeze", "minecraft:generic"]),
                tags: vec![(id("minecraft:is_freezing"), ids(&["minecraft:freeze"]))],
            },
            ..TagSources::default()
        }
    }

    /// A registry order the tags were not bound against moves rows, never answers.
    #[test]
    fn rebinding_to_another_registry_order_follows_the_new_rows() {
        let first = ["minecraft:pillager", "minecraft:zombie", "test:illusioner"];
        let second = ["test:illusioner", "minecraft:zombie", "minecraft:pillager"];
        let one = TagGeneration::bind(&Order(first.to_vec()), &sources(&first));
        let two = TagGeneration::bind(&Order(second.to_vec()), &sources(&second));
        let raiders = |generation: &TagGeneration, name: &str, order: &[&str]| {
            let row = order.iter().position(|n| *n == name).unwrap() as u32;
            generation.entity_has(EntityTypeTag::Raiders, EntityTypeRow(row))
        };
        for (generation, order) in [(&one, &first[..]), (&two, &second[..])] {
            assert!(raiders(generation, "minecraft:pillager", order));
            assert!(raiders(generation, "test:illusioner", order));
            assert!(!raiders(generation, "minecraft:zombie", order));
        }
        let zombie = RegistryRows::row(&two, RowRegistry::ENTITY_TYPE, &id("minecraft:zombie"));
        assert_eq!(zombie, Some(1));
        let raiders_tag = id("minecraft:raiders");
        assert!(two.has_tag(RowRegistry::ENTITY_TYPE, &raiders_tag, 0));
        assert!(!two.has_tag(RowRegistry::ENTITY_TYPE, &raiders_tag, 1));
    }

    #[test]
    fn ids_answer_back_from_the_rows_the_same_binding_gave() {
        let order = ["minecraft:pillager", "minecraft:zombie", "test:illusioner"];
        let generation = TagGeneration::bind(&Order(order.to_vec()), &sources(&order));
        let rows = generation.rows();
        for (row, name) in order.iter().enumerate() {
            let row = row as u32;
            assert_eq!(rows.row(RowRegistry::ENTITY_TYPE, name), Some(row));
            assert_eq!(
                rows.id_of(RowRegistry::ENTITY_TYPE, row)
                    .map(Identifier::as_str),
                Some(*name)
            );
        }
        assert!(rows.id_of(RowRegistry::ENTITY_TYPE, 3).is_none());
        assert!(rows.id_of(RowRegistry::DAMAGE_TYPE, 0).is_none());
        assert!(rows.id_of(RowRegistry::ITEM, 0).is_none());
        let damage = ["minecraft:freeze", "minecraft:generic"];
        let generation = TagGeneration::bind(&Order(damage.to_vec()), &sources(&[]));
        let rows = generation.rows();
        for (row, name) in damage.iter().enumerate() {
            let row = row as u32;
            assert_eq!(rows.row(RowRegistry::DAMAGE_TYPE, name), Some(row));
            assert_eq!(
                rows.id_of(RowRegistry::DAMAGE_TYPE, row)
                    .map(Identifier::as_str),
                Some(*name)
            );
        }
        assert!(rows.id_of(RowRegistry::DAMAGE_TYPE, 2).is_none());
    }

    #[test]
    fn damage_tags_answer_by_registry_row() {
        let generation = TagGeneration::bind(
            &Order(vec!["minecraft:freeze", "minecraft:generic"]),
            &sources(&[]),
        );
        let freeze = generation.damage_row_of("minecraft:freeze").unwrap();
        let generic = generation.damage_row_of("minecraft:generic").unwrap();
        assert!(generation.damage_has(DamageTypeTag::IsFreezing, freeze));
        assert!(!generation.damage_has(DamageTypeTag::IsFreezing, generic));
    }
}
