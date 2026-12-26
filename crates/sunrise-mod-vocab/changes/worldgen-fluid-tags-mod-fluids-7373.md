# Fluid tags in world generation resolve a mod's world fluids

World generation's fluid tags resolve their entries against the whole fluid registry, as `TagLoader` does for the static `Registries.FLUID`: a tag (`data/<ns>/tags/fluid/`), in any namespace, may name a mod's `world` fluid and its `flowing_` form, including `minecraft:water` and `minecraft:lava`. Before, only vanilla's five fluids resolved: a tag naming a mod fluid logged `names what is missing` and, with a required entry, was dropped from world generation, so a `minecraft:water` that named a mod fluid lost vanilla's own entries too. A required entry naming a fluid nobody registered is still refused, and vanilla's tags keep their entries and order.

The fluid still has no bit in a vanilla fluid mask, so a world generation predicate or survival rule naming the tag does not match it (#7383).

A mod that set `"required": false` on every mod fluid entry to keep its tag can drop the flag.
