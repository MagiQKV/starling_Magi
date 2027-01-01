//! The `container_opened` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A player opens one of the game's own menus (`ServerPlayer.openMenu`; the
    /// job of NeoForge's `PlayerContainerEvent.Open`, which comes after the
    /// menu is open and cannot stop it): `kind` is the menu type
    /// (`minecraft:generic_9x3`, `minecraft:furnace`, `minecraft:crafting`,
    /// `minecraft:merchant`, `minecraft:anvil`, `minecraft:lectern`...; a
    /// horse's inventory is `minecraft:horse_inventory`) and `pos` the block
    /// it belongs to, none for a villager, a mount or a vehicle's chest.
    /// Heard after the checks that refuse the menu (a locked container, a
    /// spectator) and before the menu that was open closes. Set `cancel` and
    /// nothing opens: the open menu stays as it was and the click is spent.
    /// A chest, barrel, shulker box, furnace, ender chest or other block container asks
    /// in the block's use, before the open rolls the container's loot table, counts its
    /// statistic (`open_chest`, `open_barrel`, `open_shulker_box`, `open_enderchest`) or
    /// angers piglins, so a cancelled open leaves none of them behind, and no lid
    /// animation, sound, viewer count or menu. A mod that must refuse a player's menu (a
    /// permission) listens here: it is told of a block's use, a chest minecart or boat,
    /// a horse's inventory, a villager's trade, the workstations and
    /// `PlayerRef::open_mod_menu`, and `player_container_open` only tells that the menu
    /// opened. With no listener nothing is asked. If a listener takes away or replaces
    /// the block, nothing opens even though it let the open through. A `block_lock_check`
    /// that locks refuses first, without this being asked; a lock, unlike a cancel here,
    /// still counts the statistic and angers piglins, as vanilla does.
    /// The opener is the active actor for the call, so `host.players().acting_player()`,
    /// `PlayerRef::tell` and the item helpers reach them. Not heard: a chest menu a mod
    /// opens itself (`PlayerRef::open_chest_menu`; the mod already decided), the inventory
    /// screen, and the editors (sign, book, command block). Server-side, for every player of the world.
    #[hook(
        target = "sunrise_gameplay::game::native_hooks::base::ServerGame<'_>::native_container_opened",
        dispatch = "flat",
        side = "server",
        contract = "cancel",
        out = "cancel",
        neoforge = "none (not NeoForge's PlayerContainerEvent.Open: this hook can cancel the opening)",
        cancellable = true
    )]
    fn container_opened(
        player: u128,
        name: &str,
        kind: &str,
        pos: Option<[i32; 3]>,
        cancel: &mut bool,
    );
}
