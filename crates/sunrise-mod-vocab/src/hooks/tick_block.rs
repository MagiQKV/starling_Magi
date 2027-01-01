//! The `tick_block` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// An authoritative server's `ServerLevel.tickBlock` is about to run a
    /// due scheduled tick of the block `state` at `pos` (`BlockState.tick`):
    /// the block is still the one the tick was scheduled for. Change the
    /// block with `LevelWriteHost::set_block_property` and set `handled` to skip the
    /// block's own tick; a block changed without `handled` takes its own
    /// tick as it is now, if it is still the tick's block.
    /// If the block's owner subscribes and is disabled, the occurrence is held
    /// before dispatch, including for any enabled Parts attached to the block.
    /// Once re-enabled, the held occurrence is dispatched once with its original
    /// deadline, priority and order.

    /// The level view provides `LevelHost::game_time` and `LevelHost::block_entity(pos)` (whose `BlockEntityRef::level` addresses its container).
    #[notes = "`tick_block`'s level view reads the game time (`LevelHost::game_time`) and lends the block's block entity with `LevelHost::block_entity(pos)`, whose `BlockEntityRef::level` addresses the container at `pos` through `LevelHost::container_size` and `LevelHost::with_container_stack`."]
    #[hook(
        dispatch = "flat",
        side = "server",
        contract = "cancel",
        out = "handled",
        scope = "block",
        inert = "*handled = true;",
        key = "state",
        version = 2,
        target = "sunrise_gameplay_common::game::native_hooks::base::GameLevel<'_>::native_tick_block",
        neoforge = "none (vanilla BlockBehaviour.tick; NeoForge adds no event or extension for it)"
    )]
    fn tick_block(
        dimension: LevelDimension,
        pos: BlockPos,
        state: BlockState,
        handled: &mut bool,
        #[engine] ticks: &mut Ticks,
    );
}
