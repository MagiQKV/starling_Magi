# Mob projection replacement removed

The native mixin target `sunrise_gameplay_common::game::creatures::seen` has been removed. The engine can reuse a mob projection across entity turns in both plain and moddable builds. Keeping this replacement point would require reconstructing the projection to run the replacement on every refresh.

Remove declarations targeting this key. For live entity reads, use `mod_api::Hooks::entity_tick_pre` or `entity_tick_post` and the supplied `Host`. For dimension changes, use `entity_size`. There is no direct replacement for a mixin that supplied the entire projection.
