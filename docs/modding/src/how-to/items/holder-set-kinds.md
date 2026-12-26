# Custom holder set kinds

Any mod can register a custom holder set kind in `neoforge:holder_set_type` (`HOLDER_SET_TYPES_REGISTRY`,
NeoForge's `HolderSetType` / `ICustomHolderSet`). Once registered, any mod or datapack can write
`{"type": "<ns>:<name>", ...}` wherever Sunrise reads a holder set: loot predicates and functions,
enchantment fields, worldgen biome/block/fluid/structure predicates, and `HolderSet` fields in
mod-declared datapack registries.

## Registering a kind

Implement `HolderSetKind` and register it once during `Hooks::register` with
`Registrar::register_holder_set_type`:

```rust
{{#include ../../../examples/src/holder_set_kinds.rs:register_kind}}
```

Registration follows the same startup rules as other synced mod registries:

- `id` must belong to a namespace owned by the registering mod (`minecraft:` and `neoforge:` are
  reserved, including the four built-in kinds `neoforge:any`, `neoforge:and`, `neoforge:or`, and
  `neoforge:not`).
- Duplicate kind IDs across mods fail startup, naming both mods.
- `neoforge:holder_set_type` is synced (`sync = true`), so `side = "server"` packages cannot
  register into it.

## Decoding and resolving

`HolderSetKind::decode` receives a `DatapackValue::Map` holding the JSON object's fields with
`"type"` stripped, and returns `Self::Config` (`Wire + Send + Sync + 'static`). Return
`HolderSetError::field(name, message)` when a field is missing or malformed.

`HolderSetKind::resolve` receives `&Self::Config` and `&dyn HolderSetLookup` and returns the
member IDs in the iteration order callers should observe:

- `lookup.registry()` returns the canonical target registry ID (for example `minecraft:block` or
  `minecraft:worldgen/biome`).
- `lookup.entries()` returns every entry ID in registry order, or `Err` when the registry universe
  is unavailable at that load site.
- `lookup.contains_entry(id)` checks membership in the target registry.
- `lookup.tag(tag)` returns a tag's bound members in tag order. A defined empty tag succeeds with
  `Ok(vec![])`; an undefined tag returns `Err` (`Missing tag: '...' in '...'`, matching vanilla's
  `HolderSetCodec.lookupTag`), except in structure processors where vanilla reads undefined block
  tags as empty.
- `lookup.resolve_nested(value)` decodes a nested holder-set operand (entry ID, `#tag`, list,
  `neoforge:*`, or any registered custom kind) through the same decoder as a top-level set. A kind
  that resolves back to itself with the same data is refused with an error. A kind that builds new
  data at every step recurses as it would under NeoForge.

The engine validates every returned entry ID against the target registry and deduplicates while
preserving first-occurrence order. Returning an empty `Vec` produces a valid empty set.

## Refusals, panics, and multiplayer sync

- An unknown kind ID, a `decode` error, an `Err` from `resolve`, or an unknown entry ID returned
  by `resolve` fails the owning data file with an error naming the kind and field. On `/reload`,
  the failed candidate is refused and the previous generation stays active.
- Every call into a custom kind runs under its owning mod's panic fence: a panic fails the current
  load with a diagnostic naming the mod and kind and disables that owner's callbacks rather than
  crashing the server or client.
- `neoforge:holder_set_type` syncs during configuration. Sunrise peers receive custom holder-set
  objects in synced `RegistryData` and rebind them atomically on `UpdateTags`; non-Sunrise peers
  receive vanilla-readable resolved holder lists.
