//! JEI bookmark list (ingredients and recipes) with JSON persistence.

use crate::api::{RecipeTypeId, SubtypeManager, TypedIngredient, UidContext};
use mod_api::{FluidIdentity, FluidStack, Host, Identifier, ItemStack};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// One bookmark entry shown in JEI's left-side bookmark overlay.
#[derive(Clone, Debug, PartialEq)]
pub enum BookmarkEntry {
    /// A bookmarked ingredient (item, fluid, or custom).
    Ingredient(TypedIngredient),
    /// A bookmarked recipe (category + recipe ID + representative output ingredient).
    Recipe {
        recipe_type: RecipeTypeId,
        recipe_id: String,
        output: TypedIngredient,
    },
}

impl BookmarkEntry {
    /// The representative ingredient drawn in the bookmark slot.
    pub fn display_ingredient(&self) -> &TypedIngredient {
        match self {
            Self::Ingredient(ing) => ing,
            Self::Recipe { output, .. } => output,
        }
    }

    /// Stable deduplication key using `subtypes`.
    pub fn key(&self, host: &dyn Host, subtypes: &SubtypeManager) -> String {
        match self {
            Self::Ingredient(ing) => {
                format!("ing:{}", subtypes.uid(host, ing, UidContext::Ingredient))
            }
            Self::Recipe {
                recipe_type,
                recipe_id,
                ..
            } => format!("rec:{recipe_type}::{recipe_id}"),
        }
    }
}

/// Ordered list of JEI bookmarks persisted to `config/jei/bookmarks.json`.
#[derive(Clone, Debug, Default)]
pub struct BookmarkList {
    entries: Vec<BookmarkEntry>,
}

impl BookmarkList {
    /// All bookmark entries in display order.
    pub fn entries(&self) -> &[BookmarkEntry] {
        &self.entries
    }

    /// True when no bookmarks are saved.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Toggle `entry`: removes it if already present, otherwise appends it.
    /// Returns `true` if added, `false` if removed.
    pub fn toggle(
        &mut self,
        host: &dyn Host,
        entry: BookmarkEntry,
        subtypes: &SubtypeManager,
    ) -> bool {
        let key = entry.key(host, subtypes);
        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.key(host, subtypes) == key)
        {
            self.entries.remove(pos);
            false
        } else {
            self.entries.push(entry);
            true
        }
    }

    /// Whether `entry` is currently bookmarked.
    pub fn contains(
        &self,
        host: &dyn Host,
        entry: &BookmarkEntry,
        subtypes: &SubtypeManager,
    ) -> bool {
        let key = entry.key(host, subtypes);
        self.entries.iter().any(|e| e.key(host, subtypes) == key)
    }

    /// Move bookmark at `index` by `delta` (`-1` or `+1`), clamped to valid bounds.
    pub fn move_entry(&mut self, index: usize, delta: isize) -> bool {
        if index >= self.entries.len() {
            return false;
        }
        let target = index as isize + delta;
        if target < 0 || target as usize >= self.entries.len() {
            return false;
        }
        self.entries.swap(index, target as usize);
        true
    }

    /// Clear all bookmarks.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Save bookmarks to `path` as JSON.
    pub fn save_to_file(&self, host: &dyn Host, path: &Path) -> Result<(), std::io::Error> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let disk: Vec<DiskBookmark> = self
            .entries
            .iter()
            .filter_map(|e| DiskBookmark::from_entry(host, e))
            .collect();
        let json = serde_json::to_string_pretty(&disk)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        std::fs::write(path, json)
    }

    /// Load bookmarks from `path` if it exists; missing or unreadable files return an empty list.
    pub fn load_from_file(host: &dyn Host, path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let Ok(disk) = serde_json::from_str::<Vec<DiskBookmark>>(&text) else {
            return Self::default();
        };
        let entries = disk
            .into_iter()
            .filter_map(|d| d.into_entry(host))
            .collect();
        Self { entries }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum DiskBookmark {
    Item {
        id: String,
    },
    Fluid {
        id: String,
        amount: u32,
    },
    Recipe {
        recipe_type: String,
        recipe_id: String,
        output_item: String,
    },
}

impl DiskBookmark {
    fn from_entry(host: &dyn Host, entry: &BookmarkEntry) -> Option<Self> {
        match entry {
            BookmarkEntry::Ingredient(TypedIngredient::Item(s)) => Some(Self::Item {
                id: s.item().id(host)?.to_owned(),
            }),
            BookmarkEntry::Ingredient(TypedIngredient::Fluid(f)) => Some(Self::Fluid {
                id: crate::api::ingredient::fluid_identity_id(host, &f.fluid),
                amount: f.amount,
            }),
            BookmarkEntry::Ingredient(TypedIngredient::Custom(_)) => None,
            BookmarkEntry::Recipe {
                recipe_type,
                recipe_id,
                output,
            } => Some(Self::Recipe {
                recipe_type: recipe_type.0.clone(),
                recipe_id: recipe_id.clone(),
                output_item: output.resource_id(host),
            }),
        }
    }

    fn into_entry(self, host: &dyn Host) -> Option<BookmarkEntry> {
        match self {
            Self::Item { id } => {
                let parsed = Identifier::parse(&id).ok()?;
                let key = host.item_key(&parsed)?;
                Some(BookmarkEntry::Ingredient(TypedIngredient::Item(
                    ItemStack::of(key),
                )))
            }
            Self::Fluid { id, amount } => {
                let identity = FluidIdentity::of_name(&id)?;
                Some(BookmarkEntry::Ingredient(TypedIngredient::Fluid(
                    FluidStack {
                        fluid: identity,
                        amount,
                        components: None,
                    },
                )))
            }
            Self::Recipe {
                recipe_type,
                recipe_id,
                output_item,
            } => {
                let parsed = Identifier::parse(&output_item).ok()?;
                let key = host.item_key(&parsed)?;
                Some(BookmarkEntry::Recipe {
                    recipe_type: RecipeTypeId::new(recipe_type),
                    recipe_id,
                    output: TypedIngredient::Item(ItemStack::of(key)),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{CustomIngredient, IngredientTypeId};
    use mod_api::Text;

    fn custom_entry(id: &str) -> BookmarkEntry {
        BookmarkEntry::Ingredient(TypedIngredient::Custom(CustomIngredient {
            type_id: IngredientTypeId::new("test:item"),
            id: id.to_owned(),
            display_name: Text::literal(id),
            mod_id: "test".to_owned(),
            data: None,
        }))
    }

    struct DummyHost;
    impl mod_api::Host for DummyHost {}
    mod_api::impl_host_areas!(DummyHost);

    #[test]
    fn toggle_reorder_and_roundtrip() {
        let host = DummyHost;
        let subtypes = SubtypeManager::default();
        let mut list = BookmarkList::default();
        let a = custom_entry("test:diamond");
        let b = custom_entry("test:emerald");
        assert!(list.toggle(&host, a.clone(), &subtypes));
        assert!(list.toggle(&host, b.clone(), &subtypes));
        assert_eq!(list.entries().len(), 2);
        assert!(list.move_entry(0, 1));
        assert_eq!(list.entries()[0], b);
        assert!(!list.toggle(&host, a.clone(), &subtypes));
        assert_eq!(list.entries().len(), 1);
    }
}
