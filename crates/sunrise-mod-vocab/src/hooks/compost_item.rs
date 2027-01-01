//! The `compost_item` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// An item is about to go into the composter at `pos`, whether a player uses it on the
    /// composter (`ComposterBlock.useItemOn`) or a hopper moves it in
    /// (`ComposterBlock.InputContainer`), before the layer, the sound, the particles or the item's
    /// removal. Set `cancel` and the composter takes nothing: its level stays, the player's stack
    /// is not used and a hopper keeps the item in its slot. A player's click on a composter
    /// that cannot take the item (level 7 or full) is not told. The listener has the game in its
    /// hands: straight after it returns without cancelling, the game checks that the composter is
    /// still there at the same level and, for a player, that the held stack is unchanged; if not,
    /// the click is spent and nothing is composted. A hopper or dropper is asked before the item
    /// leaves its slot, and moves nothing if the listener changed that slot or its block. Server-side.
    #[hook(
        target = "sunrise_gameplay::game::native_hooks::base::ServerGame<'_>::native_compost_item",
        dispatch = "flat",
        side = "server",
        contract = "cancel",
        out = "cancel",
        neoforge = "PlayerInteractEvent.RightClickBlock (cancelable) and IItemHandler.isItemValid",
        cancellable = true,
        version = 2
    )]
    fn compost_item(pos: [i32; 3], item: &str, cancel: &mut bool);
}
