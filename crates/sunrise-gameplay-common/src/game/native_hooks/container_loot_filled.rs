use super::*;
use crate::game::container_loot_level::LootTarget;

// Admission preserves the list's counts through every listener. Only placement
// trims them; reuse ordinary validation to obtain the effective maximum.
fn trim_placement_stacks(drops: &mut [ItemStack], items: &sunrise_items::items::Items) {
    for stack in drops {
        let Ok(value) = stack.try_into_api() else {
            continue;
        };
        if let Err(mod_api::StackWriteError::CountExceeded { maximum }) =
            value.try_into_engine(items)
        {
            stack.count = maximum;
        }
    }
}

pub trait ContainerLootFilledGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    fn container_fill_hook(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        table: &str,
        target: LootTarget,
        origin: [f64; 3],
        player: Option<mod_api::PlayerRef>,
        drops: &mut Vec<ItemStack>,
    ) {
        if !mod_api::__private::listened(mod_api::HookId::ContainerLootFilled) {
            return;
        }
        self.with_level(lp, |_, level, _| {
            level.container_fill_hook(table, target, origin, player, drops)
        });
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> ContainerLootFilledGameExt1<'__sg> for G {}

impl GameLevel<'_> {
    pub(in crate::game) fn native_container_loot_filled(
        &self,
        context: &ContainerLootFilled<'_>,
        drops: &mut Vec<ItemStack>,
    ) {
        self.fire_container_loot_filled(context, drops);
        drops.retain(|stack| stack.count > 0 && &*stack.item != "minecraft:air");
    }
}
impl GameLevel<'_> {
    pub(in crate::game) fn container_fill_hook(
        &mut self,
        table: &str,
        target: LootTarget,
        origin: [f64; 3],
        player: Option<mod_api::PlayerRef>,
        drops: &mut Vec<ItemStack>,
    ) {
        if !self.native_authoritative
            || !mod_api::__private::listened(mod_api::HookId::ContainerLootFilled)
        {
            return;
        }
        let dimension = self.dimension.key().id().to_owned();
        let context =
            mod_api::ContainerLootFilled::from(mod_api::__private::built::ContainerLootFilled {
                table,
                dimension: &dimension,
                origin,
                block: match target {
                    LootTarget::Block((x, y, z)) => Some([x, y, z]),
                    _ => None,
                },
                entity: match target {
                    LootTarget::Cart(id) | LootTarget::Boat(id) => Some(id),
                    _ => None,
                },
                opener: player.map(|p| p.uuid()),
            });
        let original = drops.clone();
        self.native_container_loot_filled(&context, drops);
        if *drops != original {
            trim_placement_stacks(drops, self.items);
        }
    }
}

use crate::game::GameGameExt1 as _;
