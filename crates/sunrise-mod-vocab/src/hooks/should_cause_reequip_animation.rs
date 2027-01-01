//! The `should_cause_reequip_animation` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// NeoForge's `IItemExtension.shouldCauseReequipAnimation`: whether the first-person hand lowers and raises again to show `stack` in place of `old`.
    #[notes = r#"### Hand re-equip animation

`ItemPart::should_cause_reequip_animation` mirrors NeoForge's `IItemExtension.shouldCauseReequipAnimation` and `ClientHooks.shouldCauseReequipAnimation`. `stack` is the stack the hand holds now, `old` is the stack the hand shows, `hand` is the logical hand (`Hand::Main` or `Hand::Off`), `slot` is the matching logical `EquipmentSlot` (`EquipmentSlot::MainHand` or `EquipmentSlot::OffHand`), and `slot_changed` compares the selected hotbar slot with the previous nonempty main-hand check (always `false` for the off hand). `reequip` starts with vanilla's answer (`!FirstPersonHandsAndItems.shouldInstantlyReplaceVisibleItem`, after vanilla's immediate replacements have run): `true` selects the normal lowering animation and `false` shows `stack` without a re-equip dip. Asked on each non-busy client tick before updating hand heights, main hand before off hand, whenever both `old` and `stack` are nonempty; only the `ItemPart`s attached to `old`'s item are asked, and each Part receives fresh copies of the engine's inputs with only `reequip` carried forward. Client-side."#]
    #[hook(
        receiver = "read",
        dispatch = "flat",
        side = "client",
        version = 2,
        contract = "listen",
        event_per_listener = true,
        scope = "item",
        key = "old",
        neoforge = "IItemExtension.shouldCauseReequipAnimation"
    )]
    fn should_cause_reequip_animation(
        stack: &ItemStack,
        old: &ItemStack,
        hand: Hand,
        slot: EquipmentSlot,
        slot_changed: bool,
        reequip: &mut bool,
    );
}
