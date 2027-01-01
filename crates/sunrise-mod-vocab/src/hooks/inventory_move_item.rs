//! The `inventory_move_item` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A hopper or a dropper is about to move one item between containers, a composter's
    /// bone meal included (`HopperBlockEntity::ejectItems` and `suckInItems`,
    /// `DropperBlock::dispenseFrom` into a container). Set `cancel` to leave it in its source slot;
    /// a dropper whose target container is refused keeps the item and drops nothing. A full
    /// target is not asked about. A chest
    /// boat or minecart is reported at the block it is in.
    #[hook(
        target = "sunrise_gameplay::game::native_hooks::base::ServerGame<'_>::native_inventory_move_item",
        receiver = "read",
        dispatch = "flat",
        side = "server",
        contract = "cancel",
        out = "cancel",
        host = "read",
        neoforge = "none (NeoForge has no such event; Bukkit's InventoryMoveItemEvent, which a dropper fires too)",
        cancellable = true,
        version = 2
    )]
    fn inventory_move_item(source: [i32; 3], destination: [i32; 3], item: &str, cancel: &mut bool);
}
