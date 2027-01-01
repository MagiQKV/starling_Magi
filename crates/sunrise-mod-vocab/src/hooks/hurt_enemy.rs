//! The `hurt_enemy` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Server-side listener for every player fired after a hit lands on mob `entity` (`kind`) holding `stack` (before post-attack enchantments/wear; Ender Dragon part hits report the dragon as `minecraft:ender_dragon` via `parentMob`, player targets are omitted); read `stack` with `get` and call `project` only to keep an owned copy.
    #[hook(
        target = "sunrise_gameplay::game::native_hooks::base::ServerGame<'_>::native_hurt_enemy",
        dispatch = "flat",
        side = "server",
        contract = "listen",
        scope = "item",
        key = "stack",
        version = 2,
        neoforge = "none (vanilla Item.hurtEnemy; NeoForge adds no event or extension for it); LivingDamageEvent.Post comes later"
    )]
    fn hurt_enemy(stack: mod_api::ItemStackView<'_>, entity: u32, kind: &str);
}
