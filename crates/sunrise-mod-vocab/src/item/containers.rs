//! Moved here from the game so mods can name it.
#[allow(unused_imports)]
use crate::*;
/// A mod's block entity, read and changed through its fields
/// (`ModBlockEntityFields`) as a struct's: `entity.nbt`. Each change goes
/// through `DerefMut` and gives it a new `revision`, so a client tells
/// whether what it kept of it (`BlockEntityDraw::keep`) is still right
/// without comparing the whole entity, and no write can skip that. Its type
/// identity is fixed at construction and is not part of the mutable fields.
// exhaustive: its fields are private, so mods cannot build or destructure it
// no wire: live native block entity state.
pub struct ModBlockEntity {
    pub(crate) id: String,
    pub(crate) fields: ModBlockEntityFields,
    pub(crate) revision: ModRevision,
}
/// What a `ModBlockEntity` can change: its saved compound without `id`,
/// `x`, `y`, `z` and `Items`, its item slots
/// (`Items`) when its block has a container (`ModContainer`), and the data
/// slots its menu shows (`ContainerData`: a furnace menu's flame and arrow),
/// which the mod sets and nothing saves.
#[derive(Clone, Debug, Default, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(sunrise_mod_api_macros::Wire)]
pub struct ModBlockEntityFields {
    pub nbt: Compound,
    pub items: Vec<Option<ItemStack>>,
    pub data: Vec<i32>,
}
/// Which contents a `ModBlockEntity` has had: one per entity made (a clone
/// is another), counted on by each change. Equal revisions, equal contents.
/// Neither saved nor compared.
#[derive(sunrise_mod_api_macros::Wire, Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct ModRevision {
    pub(crate) born: u64,
    pub(crate) changes: u64,
}
impl ModRevision {
    // hidden: the game verifies callback snapshots still name their engine entity
    #[doc(hidden)]
    pub fn identity(self) -> u64 {
        self.born
    }

    // hidden: game write-back retains the callback's revision, not a new single write
    #[doc(hidden)]
    pub fn changes(self) -> u64 {
        self.changes
    }

    // hidden: copy the engine's revision data at the game boundary
    #[doc(hidden)]
    pub fn from_snapshot(born: u64, changes: u64) -> Self {
        Self { born, changes }
    }
}
impl ModBlockEntity {
    // hidden: game snapshot construction, retaining the engine's revision identity
    #[doc(hidden)]
    pub fn from_snapshot(id: String, fields: ModBlockEntityFields, revision: ModRevision) -> Self {
        Self {
            id,
            fields,
            revision,
        }
    }

    pub fn new(id: String, fields: ModBlockEntityFields) -> Self {
        Self {
            id,
            fields,
            revision: ModRevision {
                born: sunrise_mod_runtime::block_entities::new_identity(),
                changes: 0,
            },
        }
    }
    /// The block entity's immutable type id (`mymod:machine`).
    ///
    /// Mods cannot assign the private `id` field:
    /// ```compile_fail,E0616
    /// let mut entity = mod_api::ModBlockEntity::default();
    /// entity.id = String::from("other:machine");
    /// ```
    ///
    /// Even with mutable access to the entity, `id()` returns a shared `&str`:
    /// ```compile_fail,E0596
    /// let entity = &mut mod_api::ModBlockEntity::default();
    /// entity.id().make_ascii_uppercase();
    /// ```
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn revision(&self) -> ModRevision {
        self.revision
    }
    /// A client's copy loads the tag the server sent (`loadWithComponents`
    /// in `ClientPacketListener.handleBlockEntityData`): `tag`'s fields
    /// replace its own of the same names. One it already has as sent is
    /// left alone, so a tag sent again unchanged keeps its revision.
    pub fn merge_update_tag(&mut self, tag: &Compound) {
        for (k, v) in tag {
            if self.nbt.get(k) != Some(v) {
                self.nbt.insert(k.clone(), v.clone());
            }
        }
    }
}
impl Default for ModBlockEntity {
    fn default() -> Self {
        Self::new(String::new(), ModBlockEntityFields::default())
    }
}
impl Clone for ModBlockEntity {
    fn clone(&self) -> Self {
        Self::new(self.id.clone(), self.fields.clone())
    }
}
impl PartialEq for ModBlockEntity {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.fields == other.fields
    }
}
impl std::fmt::Debug for ModBlockEntity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModBlockEntity")
            .field("id", &self.id)
            .field("fields", &self.fields)
            .finish()
    }
}
impl std::ops::Deref for ModBlockEntity {
    type Target = ModBlockEntityFields;
    fn deref(&self) -> &ModBlockEntityFields {
        &self.fields
    }
}
impl std::ops::DerefMut for ModBlockEntity {
    fn deref_mut(&mut self) -> &mut ModBlockEntityFields {
        self.revision.changes += 1;
        &mut self.fields
    }
}
/// The declared admission rule for a slot, beside its face rules and stack limits.
/// In world insertion, [`crate::BlockEntityPart::can_place_item`] replaces this rule when
/// it returns `Some`; `None` keeps it. Menu slots keep the declared rule and
/// `menu_slot_rules`, independently of the block entity's answer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// exhaustive: the three admission rules are the whole set a declaration can name
#[derive(sunrise_mod_api_macros::Wire)]
pub enum ModContainerInsertRule {
    /// Accept any item that the slot's other container rules allow.
    #[default]
    Any,
    /// Accept an item only while the slot is empty.
    OnlyWhenEmpty,
    /// Accept an item while the slot is empty or already holds the same item and components.
    SameKind,
}

impl ModContainerInsertRule {
    /// Whether this rule admits `offered` for the slot's current contents.
    pub fn allows(self, current: Option<&ItemStack>, offered: &ItemStack) -> bool {
        match self {
            Self::Any => true,
            Self::OnlyWhenEmpty => current.is_none(),
            Self::SameKind => {
                current.is_none_or(|held| held.same_item(offered) && held.same_components(offered))
            }
        }
    }
}

/// The container of a mod block's block entity, as a `WorldlyContainer`
/// says it: its slot count, the slots each face reaches
/// (`getSlotsForFace`, by `Direction`: down, up, north, south, west, east),
/// and the slots hoppers may put into (`canPlaceItemThroughFace`) and take
/// from (`canTakeItemThroughFace`); and the vanilla menu that shows its
/// slots when the block is used, if any (`MOD_MENUS`).
///
/// Validated at registration (`Registrar::block_container`): `slots` must be at most 256, every
/// index in `faces`, `inputs` and `outputs` must be `< slots`, and `insert_rules.len()` must be
/// `<= slots`. An unsupported or slot-count-mismatched `menu` is ignored without changing
/// `slots`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
// exhaustive: mods construct the declaration when calling Registrar::block_container
#[derive(sunrise_mod_api_macros::Wire)]
pub struct ModContainer {
    /// Number of persisted slots. Registration refuses counts over 256: vanilla's
    /// `ItemStackWithSlot.CODEC` stores slot indices in an unsigned byte.
    pub slots: usize,
    pub faces: [Vec<usize>; 6],
    pub inputs: Vec<usize>,
    /// The slots items may leave through a side (`canTakeItemThroughFace`); a
    /// `BlockEntityPart::can_take_item_through_face` answer replaces this per query.
    pub outputs: Vec<usize>,
    /// The admission rule for each slot, by slot index. Missing entries mean [`Any`](ModContainerInsertRule::Any).
    pub insert_rules: Vec<ModContainerInsertRule>,
    pub menu: Option<String>,
    /// Where the saved `Items` list lives in the block entity's saved compound, one key per
    /// level (`["Inventory", "Items"]`); empty keeps the top-level `Items`. The last key names
    /// the list and the earlier ones nested compounds, which keep their other fields.
    pub items_path: Vec<String>,
}
/// The fluid tanks of a mod block's block entity, in the container's shape:
/// each tank's capacity in millibuckets, the tanks each face reaches, and
/// the tanks a fill may reach and a drain may take. The tanks' contents are
/// not here: they live in the entity's saved compound, under `fluids`, so
/// they survive restarts and the block's own tick reads them.
///
/// Validated at registration (`Registrar::block_fluids`): every index in `faces`, `inputs` and
/// `outputs` must be `< tanks.len()`. Capacities are kept as declared; a zero-capacity tank
/// accepts no fluid.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
#[derive(sunrise_mod_api_macros::Wire)]
pub struct ModFluidTanks {
    /// Each tank's capacity in millibuckets, in tank order.
    pub tanks: Vec<i32>,
    pub faces: [Vec<usize>; 6],
    /// The tanks a fill may reach (`canPlaceItemThroughFace`).
    pub inputs: Vec<usize>,
    /// The tanks a drain may take from (`canTakeItemThroughFace`).
    pub outputs: Vec<usize>,
}
/// The energy buffer of a mod block's block entity (NeoForge's
/// `SimpleEnergyHandler`): its capacity, the most one insert and one extract
/// moves, and the faces a fill may come through and a drain may leave by.
/// The amount is not here: it lives in the entity's saved compound, under
/// `energy`, so it survives restarts and the block's own tick reads it.
///
/// Validated at registration (`Registrar::block_energy`): `capacity`, `max_insert` and
/// `max_extract` must be nonnegative (`>= 0`). Zero capacity and transfer rates larger than
/// `capacity` are kept as declared.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(sunrise_mod_api_macros::Wire)]
pub struct ModEnergyBuffer {
    pub capacity: i32,
    /// The most one insert moves; 0 takes none.
    pub max_insert: i32,
    /// The most one extract moves; 0 gives none.
    pub max_extract: i32,
    /// The faces, by `Direction` number, a fill may come through.
    pub insert_faces: [bool; 6],
    /// The faces a drain may leave by.
    pub extract_faces: [bool; 6],
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mod_block_entitys_revision_moves_with_each_change_and_only_then() {
        let mut machine = ModBlockEntity::new(
            "mymod:machine".into(),
            ModBlockEntityFields {
                data: vec![0],
                ..Default::default()
            },
        );
        let made = machine.revision();
        // Reads leave it.
        assert_eq!(machine.id(), "mymod:machine");
        assert_eq!(machine.data[0] + machine.nbt.len() as i32, 0);
        assert_eq!(machine.revision(), made);
        // Every way to change a field moves it.
        let mut seen = vec![made];
        let changes: [fn(&mut ModBlockEntity); 4] = [
            |m| m.data[0] = 1,
            |m| _ = m.nbt.insert("progress".into(), Tag::Int(3)),
            |m| m.items.push(None),
            |m| **m = ModBlockEntityFields::default(),
        ];
        for change in changes {
            change(&mut machine);
            assert_eq!(machine.id(), "mymod:machine");
            assert!(!seen.contains(&machine.revision()));
            seen.push(machine.revision());
        }
        // Another entity, or a clone, never shares one, even with equal
        // contents; equality is the contents' alone.
        let copy = machine.clone();
        assert_eq!(copy, machine);
        assert!(!seen.contains(&copy.revision()));
        let other_kind = ModBlockEntity::new("mymod:other".into(), machine.fields.clone());
        assert_ne!(other_kind, machine);
        let fresh = ModBlockEntity::default();
        assert_ne!(fresh.revision(), ModBlockEntity::default().revision());
    }

    #[test]
    fn an_update_tag_sent_again_unchanged_keeps_the_revision() {
        let mut machine = ModBlockEntity::default();
        let tag = Compound::from([
            ("progress".into(), Tag::Int(3)),
            ("fuel".into(), Tag::Int(9)),
        ]);
        machine.merge_update_tag(&tag);
        let merged = machine.revision();
        machine.merge_update_tag(&tag);
        assert_eq!(machine.revision(), merged);
        // One field changed: replaced, the other kept, the revision moved.
        machine.merge_update_tag(&Compound::from([("progress".into(), Tag::Int(4))]));
        assert_ne!(machine.revision(), merged);
        assert_eq!(
            machine.nbt,
            Compound::from([
                ("progress".into(), Tag::Int(4)),
                ("fuel".into(), Tag::Int(9)),
            ])
        );
    }

    #[test]
    fn mod_container_insert_rules_match_empty_and_same_kind_slots() {
        let stone = ItemStack::new(ItemKey(0), 1).unwrap();
        let other = ItemStack::new(ItemKey(1), 1).unwrap();
        assert!(ModContainerInsertRule::Any.allows(Some(&stone), &other));
        assert!(!ModContainerInsertRule::OnlyWhenEmpty.allows(Some(&stone), &stone));
        assert!(ModContainerInsertRule::OnlyWhenEmpty.allows(None, &stone));
        assert!(ModContainerInsertRule::SameKind.allows(None, &stone));
        assert!(ModContainerInsertRule::SameKind.allows(Some(&stone), &stone));
        assert!(!ModContainerInsertRule::SameKind.allows(Some(&stone), &other));
    }
}
