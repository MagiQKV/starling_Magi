use super::*;
use sunrise_world::loot::LootToolAccess;

impl LootToolAccess for ItemStack {
    fn item_id(&self) -> &str {
        &self.item
    }

    fn enchantment_at(&self, index: usize) -> Option<(&str, i32)> {
        self.enchantments()
            .get(index)
            .map(|(id, level)| (id.as_ref(), *level as i32))
    }
}

impl sunrise_world::loot::LootAbilityTool for ItemStack {
    fn item_id(&self) -> &str {
        &self.item
    }

    fn is_empty(&self) -> bool {
        self.count == 0 || &*self.item == "minecraft:air"
    }

    fn resident_scalars(&self) -> Option<(std::num::NonZeroU32, Option<u32>)> {
        let count = std::num::NonZeroU32::new(self.count)?;
        let damage = self
            .carries_component(None, "minecraft:damage")
            .then_some(self.damage);
        Some((count, damage))
    }

    fn encode_components(&self) -> Option<sunrise_core::nbt::Tag> {
        crate::item_data::encode_extra_components(self)
    }
}
