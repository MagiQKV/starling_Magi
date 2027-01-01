use mod_api::LivingRef;
use sunrise_items::items::ItemStack;

impl crate::game::ServerGame<'_> {
    /// `IItemExtension.makesPiglinsNeutral`: does `stack`, worn by `wearer`,
    /// count as gold armour to a piglin? `neutral` arrives with vanilla's answer
    /// (`#minecraft:piglin_safe_armor`); the parts of the stack's item may set it.
    /// Server-side.
    #[inline(never)]
    pub(in crate::game) fn native_makes_piglins_neutral(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        stack: &ItemStack,
        wearer: LivingRef,
        neutral: &mut bool,
    ) {
        self.fire_makes_piglins_neutral(lp, stack, wearer, neutral);
    }
}
