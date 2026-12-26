# Monster spawners create any entity type

A monster spawner block or spawner minecart now creates any entity type its `SpawnData` names (an armor stand, a boat, a minecart, primed TNT), as vanilla 26.3's `BaseSpawner.serverTick` does; before, it created only types in the mob table and delayed on every other. No hook or type changes, but mods see new events for these spawns:

- `entity_join_level` fires for each such entity and its passengers, one attempt at a time, before the next attempt counts the entities near. A join you cancel still counts as a spawn for the spawner's effects and delay.
- `mob_spawn_position_check` and `finalize_spawn` do not fire for them: they are not a `Mob`, and NeoForge's events are a `Mob`'s.
- `entities_load` does not fire (no saved record was read), and a lightning bolt a spawner makes fires no `lightning_strike`.

Spawners do not yet make the ender dragon (#7306). Trial spawners still spawn only mob-table types (#7135).
