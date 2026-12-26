//! Game-owned residency state; no second membership directory.
use super::*;

pub struct ResidentEntities {
    pub table: Box<RefCell<sunrise_sim::join_seq::residency::table::EntityTable>>,
    pub local_player: sunrise_sim::join_seq::residency::member::Member,
}

pub trait ResidentStateGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    /// `Player.drop(stack, false)`, as `ItemUtils.createFilledResult` drops what no longer fits
    /// in the inventory: thrown from the eyes, with no thrower, statistic or drop hook.
    fn drop_plain(&mut self, stack: ItemStack) -> Option<u32> {
        self.drop_stack_from_eyes(stack, false)
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> ResidentStateGameExt1<'__sg> for G {}

impl Default for ResidentEntities {
    fn default() -> Self {
        Self {
            table: Box::new(RefCell::new(
                sunrise_sim::join_seq::residency::table::EntityTable::new(Default::default()),
            )),
            local_player: Default::default(),
        }
    }
}

#[doc(hidden)]
#[macro_export]
macro_rules! bind_resident_list {
    (Mob, $list:expr, $journal:expr, $owner:expr) => {
        $list.bind_residency_with_subtype(
            $journal,
            $owner,
            |entity| (entity.core.id, entity.join_seq()),
            |entity| {
                if matches!(
                    entity.species(),
                    sunrise_sim::mobs::Species::Villager
                        | sunrise_sim::mobs::Species::WanderingTrader
                ) {
                    sunrise_sim::join_seq::residency::EntitySubtype::Merchant
                } else {
                    sunrise_sim::join_seq::residency::EntitySubtype::Ordinary
                }
            },
        )
    };
    (Other, $list:expr, $journal:expr, $owner:expr) => {
        $list.bind_residency_with_subtype(
            $journal,
            $owner,
            |entity| (entity.id, entity.join_seq()),
            |entity| {
                use sunrise_sim::join_seq::residency::EntitySubtype;
                match entity.kind.as_str() {
                    "minecraft:block_display" => EntitySubtype::BlockDisplay,
                    "minecraft:item_display" => EntitySubtype::ItemDisplay,
                    "minecraft:text_display" => EntitySubtype::TextDisplay,
                    _ => EntitySubtype::Ordinary,
                }
            },
        )
    };
    (Cart, $list:expr, $journal:expr, $owner:expr) => {
        $list.bind_residency_with_subtype(
            $journal,
            $owner,
            |entity| (entity.core.id, entity.join_seq()),
            |entity| {
                use sunrise_sim::join_seq::residency::EntitySubtype;
                use $crate::game::minecarts::CartKind;
                match entity.kind {
                    CartKind::Chest => EntitySubtype::ChestCart,
                    CartKind::Furnace => EntitySubtype::FurnaceCart,
                    CartKind::Hopper => EntitySubtype::HopperCart,
                    CartKind::Tnt => EntitySubtype::TntCart,
                    CartKind::CommandBlock => EntitySubtype::CommandCart,
                    _ => EntitySubtype::Ordinary,
                }
            },
        )
    };
    (Item, $list:expr, $journal:expr, $owner:expr) => {
        $crate::bind_resident_list!(@core, $list, $journal, $owner)
    };
    (Orb, $list:expr, $journal:expr, $owner:expr) => {
        $crate::bind_resident_list!(@core, $list, $journal, $owner)
    };
    (Stand, $list:expr, $journal:expr, $owner:expr) => {
        $crate::bind_resident_list!(@core, $list, $journal, $owner)
    };
    (Boat, $list:expr, $journal:expr, $owner:expr) => {
        $crate::bind_resident_list!(@core, $list, $journal, $owner)
    };
    (Tnt, $list:expr, $journal:expr, $owner:expr) => {
        $crate::bind_resident_list!(@core, $list, $journal, $owner)
    };
    (Falling, $list:expr, $journal:expr, $owner:expr) => {
        $crate::bind_resident_list!(@core, $list, $journal, $owner)
    };
    (Rocket, $list:expr, $journal:expr, $owner:expr) => {
        $crate::bind_resident_list!(@core, $list, $journal, $owner)
    };
    (General, $list:expr, $journal:expr, $owner:expr) => {
        $crate::bind_resident_list!(@core, $list, $journal, $owner)
    };
    (Trident, $list:expr, $journal:expr, $owner:expr) => {
        $crate::bind_resident_list!(@core, $list, $journal, $owner)
    };
    (@core, $list:expr, $journal:expr, $owner:expr) => {
        $list.bind_residency($journal, $owner, |entity| {
            (entity.core.id, entity.join_seq())
        })
    };
    ($kind:ident, $list:expr, $journal:expr, $owner:expr) => {
        $list.bind_residency($journal, $owner, |entity| (entity.id, entity.join_seq()))
    };
}
pub use crate::bind_resident_list;
