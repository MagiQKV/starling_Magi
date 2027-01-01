use sunrise_items::items::ItemStack;

/// The hook points. Each does nothing in Sunrise.
#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// `IItemExtension.shouldCauseBlockBreakReset`: does the break that began
    /// with `stack` restart now that the main hand holds `held`? `reset`
    /// arrives with vanilla's answer; the parts of `stack`'s item may set it.
    /// Client-side.
    #[inline(never)]
    pub(in crate::game) fn native_should_cause_block_break_reset(
        &self,
        lp: &crate::game::ClientTurn,
        stack: &ItemStack,
        held: Option<&ItemStack>,
        reset: &mut bool,
    ) {
        self.fire_should_cause_block_break_reset(lp, stack, held, reset);
    }
}
