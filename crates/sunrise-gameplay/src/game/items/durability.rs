//! Shared equipment durability mutation.
use std::convert::Infallible;
use sunrise_core::nbt::Tag;
use sunrise_items::items::ItemStack;
use sunrise_world::item_durability::{self, DurabilityStack, DurabilityWorld};

/// Who wears or uses a stack as it takes wear: `ItemStack.hurtAndBreak`'s entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum Wearer {
    /// The acting player (a server's player is swapped in).
    Player,
    /// The living entity with this id: a mob, an armour stand, the dragon.
    Living(u32),
    /// No entity: a dispenser's tool, a stack nobody holds.
    Nobody,
}

pub(in crate::game) struct World<'a, 'g> {
    pub(in crate::game) game: &'a mut crate::game::ServerGame<'g>,
    pub(in crate::game) lp: &'a mut crate::game::server_side::ServerTurn,
    pub(in crate::game) original: &'a ItemStack,
    pub(in crate::game) wearer: Wearer,
    pub(in crate::game) broken: Option<ItemStack>,
}

impl DurabilityWorld for World<'_, '_> {
    type Error = Infallible;
    type Stack = DurabilityStack;

    fn storage_error(error: Infallible) -> Infallible {
        error
    }
    fn infinite_materials(&mut self, _: &mut DurabilityStack) -> Result<bool, Infallible> {
        Ok(self.lp.common.pl.creative)
    }
    fn process_enchantments(
        &mut self,
        _: &mut DurabilityStack,
        amount: i32,
    ) -> Result<i32, Infallible> {
        let loss = self
            .game
            .durability_loss(self.lp, self.original, amount as u32, self.wearer);
        Ok(loss.min(i32::MAX as u32) as i32)
    }
    fn durability_changed(
        &mut self,
        _: &mut DurabilityStack,
        damage: i32,
    ) -> Result<(), Infallible> {
        self.game
            .trigger_item_durability(self.lp, self.original, damage);
        Ok(())
    }
    fn broken(&mut self, _: &mut DurabilityStack, copy: DurabilityStack) -> Result<(), Infallible> {
        let mut stack = self.original.clone();
        stack.damage = copy.damage.unwrap_or(0) as u32;
        self.broken = Some(stack);
        Ok(())
    }
}

impl crate::game::ServerGame<'_> {
    /// Compute the server durability update without firing equip effects:
    /// the acting player's stack when `player`, else one nobody holds.
    pub fn damage_stack(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
        amount: i32,
        player: bool,
    ) -> (Option<ItemStack>, Option<ItemStack>) {
        let wearer = if player {
            Wearer::Player
        } else {
            Wearer::Nobody
        };
        self.damage_stack_worn(lp, stack, amount, wearer)
    }
    /// `damage_stack` for the stack `wearer` wears or uses.
    pub(in crate::game) fn damage_stack_worn(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
        amount: i32,
        wearer: Wearer,
    ) -> (Option<ItemStack>, Option<ItemStack>) {
        let player = wearer == Wearer::Player;
        let component = |name| stack.data().and_then(|data| data.other(name));
        let item = self.items().get(&stack.item);
        let max = match component("minecraft:max_damage") {
            Some(Tag::Int(value)) => Some(*value),
            _ => item.and_then(|item| (item.max_damage > 0).then_some(item.max_damage as i32)),
        };
        let mut projected = DurabilityStack {
            count: stack.count as i32,
            air: &*stack.item == "minecraft:air",
            max_damage: if component("!minecraft:max_damage").is_some() {
                None
            } else {
                max
            },
            damage: if component("!minecraft:damage").is_some() {
                None
            } else if stack.carries_component(item, "minecraft:damage") {
                Some(stack.damage as i32)
            } else {
                None
            },
            unbreakable: component("!minecraft:unbreakable").is_none()
                && (component("minecraft:unbreakable").is_some()
                    || item.is_some_and(|item| {
                        item.components
                            .iter()
                            .any(|component| component == "minecraft:unbreakable")
                    })),
        };
        let mut world = World {
            game: self,
            lp,
            original: stack,
            wearer,
            broken: None,
        };
        item_durability::hurt_and_break(&mut projected, &mut world, amount, player).unwrap();
        let mut updated = stack.clone();
        updated.count = projected.count.max(0) as u32;
        if let Some(damage) = projected.damage {
            updated.damage = damage as u32;
        }
        ((updated.count > 0).then_some(updated), world.broken)
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;
