//! NeoForge's built-in block data maps (`NeoForgeDataMaps`): `neoforge:flammable`,
//! `neoforge:oxidizables` and `neoforge:waxables`, as the open world's data packs
//! give them, with the inverse maps `DataMapHooks` builds for scraping and
//! unwaxing. Installed on [`Behaviours`] for the open world, as its live
//! features are; without files nothing is installed and every reader takes
//! vanilla's own answer.
use super::Behaviours;
use crate::registry::BlockStateId;
use std::sync::{Arc, RwLock};
use sunrise_core::fast_hash::{FxHashMap, FxHashSet};

/// The three maps by block id (`minecraft:stone`), values decoded.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockMaps {
    flammable: FxHashMap<String, (i32, i32)>,       // LOOKUP
    oxidizes_to: FxHashMap<String, (String, bool)>, // LOOKUP
    scrapes_to: FxHashMap<String, String>,          // LOOKUP
    waxes_to: FxHashMap<String, (String, bool)>,    // LOOKUP
    unwaxes_to: FxHashMap<String, String>,          // LOOKUP
    /// Generated axe scrape rules `(oxidized, previous)` in block-id order for rows with
    /// `generate_block_transform = true` (`DataMapHooks.onDataMapsUpdated`).
    oxidizable_transforms: Vec<(String, String)>,
    /// Generated axe wax-off rules `(waxed, unwaxed)` in block-id order for rows with
    /// `generate_block_transform = true` (`DataMapHooks.onDataMapsUpdated`).
    waxable_transforms: Vec<(String, String)>,
}

/// A decoded built-in block map value. Target names are resolved against the block registry
/// before loading the layer.
#[derive(Clone)]
pub enum BlockMapValue {
    Flammable {
        ignite_odds: i32,
        burn_odds: i32,
    },
    Oxidizable {
        next_oxidation_stage: String,
        generate_block_transform: bool,
    },
    Waxable {
        waxed: String,
        generate_block_transform: bool,
    },
}

/// Record that `from` comes back to `to` in an inverse map, keeping the lowest
/// `rank` where several blocks share `from`.
fn inverse(
    map: &mut FxHashMap<String, String>, // LOOKUP
    from: String,
    to: &str,
    rank: &impl Fn(&str) -> u32,
) {
    // LOOKUP
    match map.get(&from) {
        Some(kept) if (rank(kept), kept.as_str()) <= (rank(to), to) => {}
        _ => {
            map.insert(from, to.to_owned());
        }
    }
}

/// The loops of a map from each block to one other, each listed once in walk
/// order, sorted for a stable error.
fn cycles(map: &FxHashMap<String, String>) -> Vec<Vec<String>> {
    // LOOKUP
    let mut starts: Vec<&String> = map.keys().collect(); // ORDER-FREE: sorted keys
    starts.sort();
    let mut done = FxHashSet::default(); // LOOKUP
    let mut found = Vec::new();
    for start in starts {
        let mut path: Vec<&String> = Vec::new();
        let mut at = start;
        while !done.contains(at) {
            if let Some(i) = path.iter().position(|p| *p == at) {
                found.push(path[i..].iter().map(|p| (*p).clone()).collect());
                break;
            }
            path.push(at);
            match map.get(at) {
                Some(next) => at = next,
                None => break,
            }
        }
        done.extend(path);
    }
    found
}

impl BlockMaps {
    /// Build from decoded, merged rows. The inverse maps are derived here, never declared:
    /// where several blocks share a next stage or a waxed twin, the one with the lowest `rank`
    /// (its block registry id) is the one scraping or unwaxing gives back, a Sunrise choice
    /// where NeoForge keeps whichever its map iteration met last. An oxidation chain that loops
    /// (a block its own next stage included) is refused with an error naming the map and the
    /// blocks: its scraping steps are left out, so no walk back can hang.
    pub fn from_values<K: Into<String>>(
        values: impl IntoIterator<Item = (K, BlockMapValue)>,
        rank: impl Fn(&str) -> u32,
    ) -> Self {
        let mut maps = Self::default();
        for (block, value) in values {
            let block = block.into();
            match value {
                BlockMapValue::Flammable {
                    ignite_odds,
                    burn_odds,
                } => {
                    maps.flammable.insert(block, (ignite_odds, burn_odds));
                }
                BlockMapValue::Oxidizable {
                    next_oxidation_stage: next,
                    generate_block_transform,
                } => {
                    inverse(&mut maps.scrapes_to, next.clone(), &block, &rank);
                    maps.oxidizes_to
                        .insert(block, (next, generate_block_transform));
                }
                BlockMapValue::Waxable {
                    waxed,
                    generate_block_transform,
                } => {
                    inverse(&mut maps.unwaxes_to, waxed.clone(), &block, &rank);
                    maps.waxes_to
                        .insert(block, (waxed, generate_block_transform));
                }
            }
        }
        // ORDER-FREE: cycles() walks sorted keys
        for cycle in cycles(&maps.scrapes_to) {
            log::error!(
                "Sunrise: neoforge:oxidizables: the oxidation chain loops through {}; scraping is left out for those blocks",
                cycle.join(" -> ")
            );
            for block in &cycle {
                maps.scrapes_to.remove(block);
            }
        }
        let mut ox_rows: Vec<(u32, String, String)> = maps
            .oxidizes_to
            .iter()
            .filter(|(_, (_, generate))| *generate)
            .map(|(block, (next, _))| (rank(block), next.clone(), block.clone()))
            .collect();
        ox_rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.2.cmp(&b.2)));
        maps.oxidizable_transforms = ox_rows
            .into_iter()
            .map(|(_, from, to)| (from, to))
            .collect();

        let mut wax_rows: Vec<(u32, String, String)> = maps
            .waxes_to
            .iter()
            .filter(|(_, (_, generate))| *generate)
            .map(|(block, (waxed, _))| (rank(block), waxed.clone(), block.clone()))
            .collect();
        wax_rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.2.cmp(&b.2)));
        maps.waxable_transforms = wax_rows
            .into_iter()
            .map(|(_, from, to)| (from, to))
            .collect();
        maps
    }
    /// Generated axe transform pairs `(oxidizables, waxables)` in block-id order for rows
    /// with `generate_block_transform = true` (`DataMapHooks.onDataMapsUpdated`).
    pub fn generated_axe_transforms(&self) -> (&[(String, String)], &[(String, String)]) {
        (&self.oxidizable_transforms, &self.waxable_transforms)
    }
    /// Whether no map gives any block a value.
    pub fn is_empty(&self) -> bool {
        self.flammable.is_empty() && self.oxidizes_to.is_empty() && self.waxes_to.is_empty()
    }
    /// `neoforge:flammable`: the block's ignite and burn odds.
    pub fn flammable(&self, block: &str) -> Option<(i32, i32)> {
        self.flammable.get(block).copied()
    }
    /// `DataMapHooks.getNextOxidizedStage`: the block one oxidation step on.
    pub fn next_oxidation(&self, block: &str) -> Option<&str> {
        self.oxidizes_to.get(block).map(|(next, _)| next.as_str())
    }
    /// `DataMapHooks.getPreviousOxidizedStage`: the block one step back (scraping).
    pub fn previous_oxidation(&self, block: &str) -> Option<&str> {
        self.scrapes_to.get(block).map(String::as_str)
    }
    /// `DataMapHooks.getBlockWaxed`: the block's waxed twin.
    pub fn waxed(&self, block: &str) -> Option<&str> {
        self.waxes_to.get(block).map(|(waxed, _)| waxed.as_str())
    }
    /// `DataMapHooks.getBlockUnwaxed`: the block a waxed one unwaxes to.
    pub fn unwaxed(&self, block: &str) -> Option<&str> {
        self.unwaxes_to.get(block).map(String::as_str)
    }
    /// Empty canonical entries for the three built-in block maps, used when no pack defines any
    /// block map rows so the maps remain registered and sync as empty on reload.
    pub fn empty_nbt_maps() -> [(&'static str, Vec<(String, sunrise_core::nbt::Tag)>); 3] {
        [
            ("neoforge:flammable", Vec::new()),
            ("neoforge:oxidizables", Vec::new()),
            ("neoforge:waxables", Vec::new()),
        ]
    }
    /// Forward rows of the three built-in block maps in canonical NeoForge NBT form, sorted by
    /// block id for publication in `DataMaps` and client synchronization.
    pub fn nbt_maps(&self) -> [(&'static str, Vec<(String, sunrise_core::nbt::Tag)>); 3] {
        use sunrise_core::nbt::Tag;
        let mut flammable: Vec<(String, Tag)> = self
            .flammable
            .iter()
            .map(|(block, &(ignite_odds, burn_odds))| {
                (
                    block.clone(),
                    Tag::compound([
                        ("ignite_odds", Tag::Int(ignite_odds)),
                        ("burn_odds", Tag::Int(burn_odds)),
                    ]),
                )
            })
            .collect();
        flammable.sort_by(|a, b| a.0.cmp(&b.0));
        let mut oxidizables: Vec<(String, Tag)> = self
            .oxidizes_to
            .iter()
            .map(|(block, (next, generate))| {
                let mut fields = vec![("next_oxidation_stage", Tag::String(next.as_str().into()))];
                if !*generate {
                    fields.push(("generate_block_transform", Tag::Byte(0)));
                }
                (block.clone(), Tag::compound(fields))
            })
            .collect();
        oxidizables.sort_by(|a, b| a.0.cmp(&b.0));
        let mut waxables: Vec<(String, Tag)> = self
            .waxes_to
            .iter()
            .map(|(block, (waxed, generate))| {
                let mut fields = vec![("waxed", Tag::String(waxed.as_str().into()))];
                if !*generate {
                    fields.push(("generate_block_transform", Tag::Byte(0)));
                }
                (block.clone(), Tag::compound(fields))
            })
            .collect();
        waxables.sort_by(|a, b| a.0.cmp(&b.0));
        [
            ("neoforge:flammable", flammable),
            ("neoforge:oxidizables", oxidizables),
            ("neoforge:waxables", waxables),
        ]
    }
}

/// The open world's maps on [`Behaviours`]: replaced whole by each data load.
#[derive(Default)]
pub(super) struct Slot(RwLock<Option<Arc<BlockMaps>>>);

impl Behaviours {
    /// Install the open world's NeoForge block maps, replacing the last
    /// load's; `None` where its packs give none.
    pub fn set_block_maps(&self, maps: Option<Arc<BlockMaps>>) {
        *self
            .block_maps
            .0
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = maps;
    }
    /// The installed maps. Take them once per operation and reuse them.
    pub fn block_maps(&self) -> Option<Arc<BlockMaps>> {
        self.block_maps
            .0
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
    /// `read` over the installed maps without taking a reference count: the
    /// per-block readers' path, one uncontended lock read when none are installed.
    pub(crate) fn read_block_maps<R>(
        &self,
        read: impl FnOnce(&BlockMaps) -> Option<R>,
    ) -> Option<R> {
        self.block_maps
            .0
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_deref()
            .and_then(read)
    }
    /// `HoneycombItem.getWaxed` through `DataMapHooks.getBlockWaxed`: the
    /// `neoforge:waxables` twin of `state`'s block, its properties kept; none
    /// where the installed maps give the block none.
    pub fn mapped_waxed(&self, state: BlockStateId) -> Option<BlockStateId> {
        self.mapped(state, BlockMaps::waxed)
    }
    /// The axe's scrape through `DataMapHooks.getPreviousOxidizedStage`: the
    /// stage before `state`'s block in the derived `neoforge:oxidizables`
    /// inverse, its properties kept.
    pub fn mapped_scraped(&self, state: BlockStateId) -> Option<BlockStateId> {
        self.mapped(state, BlockMaps::previous_oxidation)
    }
    /// The axe's wax-off through `DataMapHooks.getBlockUnwaxed`: the block the
    /// derived `neoforge:waxables` inverse unwaxes `state`'s block to, its
    /// properties kept.
    pub fn mapped_unwaxed(&self, state: BlockStateId) -> Option<BlockStateId> {
        self.mapped(state, BlockMaps::unwaxed)
    }
    pub(super) fn mapped(
        &self,
        state: BlockStateId,
        to: impl for<'m> Fn(&'m BlockMaps, &str) -> Option<&'m str>,
    ) -> Option<BlockStateId> {
        self.read_block_maps(|maps| {
            let block = self
                .table
                .block_by_name(to(maps, self.table.name(state))?)?;
            Some(self.table.with_properties_of(block, state))
        })
    }
    /// Whether `state` is a waxed block: vanilla's `waxed_` blocks, and every
    /// block the installed `neoforge:waxables` map waxes to.
    pub fn is_waxed(&self, state: BlockStateId) -> bool {
        let name = self.table.name(state);
        name.starts_with("minecraft:waxed_")
            || self
                .read_block_maps(|maps| maps.unwaxed(name).map(drop))
                .is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use BlockMapValue::{Flammable, Oxidizable, Waxable};

    #[test]
    fn the_inverse_maps_follow_the_forward_rows() {
        let maps = BlockMaps::from_values(
            [
                (
                    "minecraft:stone",
                    Flammable {
                        ignite_odds: 5,
                        burn_odds: 20,
                    },
                ),
                (
                    "test:tin",
                    Oxidizable {
                        next_oxidation_stage: "test:tin_dull".into(),
                        generate_block_transform: true,
                    },
                ),
                (
                    "test:tin",
                    Waxable {
                        waxed: "test:waxed_tin".into(),
                        generate_block_transform: true,
                    },
                ),
            ],
            |_| 0,
        );
        assert_eq!(maps.flammable("minecraft:stone"), Some((5, 20)));
        assert_eq!(maps.next_oxidation("test:tin"), Some("test:tin_dull"));
        assert_eq!(maps.previous_oxidation("test:tin_dull"), Some("test:tin"));
        assert_eq!(maps.waxed("test:tin"), Some("test:waxed_tin"));
        assert_eq!(maps.unwaxed("test:waxed_tin"), Some("test:tin"));
        assert!(!maps.is_empty() && BlockMaps::default().is_empty());
    }

    #[test]
    fn a_shared_stage_scrapes_back_to_the_lowest_registry_id() {
        let rank = |block: &str| match block {
            "test:tin" => 7,
            "test:zinc" => 3,
            _ => 100,
        };
        // Whichever order the files list them, zinc (id 3) wins over tin (id 7).
        for (first, second) in [("test:tin", "test:zinc"), ("test:zinc", "test:tin")] {
            let maps = BlockMaps::from_values(
                [first, second].into_iter().flat_map(|block| {
                    [
                        (
                            block,
                            Oxidizable {
                                next_oxidation_stage: "test:dull".into(),
                                generate_block_transform: true,
                            },
                        ),
                        (
                            block,
                            Waxable {
                                waxed: "test:waxed".into(),
                                generate_block_transform: true,
                            },
                        ),
                    ]
                }),
                rank,
            );
            assert_eq!(maps.previous_oxidation("test:dull"), Some("test:zinc"));
            assert_eq!(maps.unwaxed("test:waxed"), Some("test:zinc"));
            assert_eq!(maps.next_oxidation("test:tin"), Some("test:dull"));
        }
    }

    #[test]
    fn a_looping_oxidation_chain_loses_its_scraping_steps_at_load() {
        // test:a -> b -> c -> a loops, test:self is its own next stage, test:d -> a does not.
        let ox = |next: &str| Oxidizable {
            next_oxidation_stage: next.into(),
            generate_block_transform: true,
        };
        let maps = BlockMaps::from_values(
            [
                ("test:a", ox("test:b")),
                ("test:b", ox("test:c")),
                ("test:c", ox("test:a")),
                ("test:self", ox("test:self")),
                ("test:d", ox("test:a")),
            ],
            |_| 0,
        );
        for block in ["test:a", "test:b", "test:c", "test:self"] {
            assert_eq!(maps.previous_oxidation(block), None, "{block}");
        }
        // Oxidizing still moves one step, so the loop only alternates.
        assert_eq!(maps.next_oxidation("test:c"), Some("test:a"));
        assert_eq!(maps.next_oxidation("test:self"), Some("test:self"));
        let (a, b) = ("test:a".to_owned(), "test:b".to_owned());
        let loops = cycles(
            &[(a.clone(), b.clone()), (b, a)]
                .into_iter()
                .collect::<FxHashMap<_, _>>(),
        );
        assert_eq!(loops, [["test:a", "test:b"]]);
    }
}
