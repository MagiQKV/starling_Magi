# Choosing a block's model from a client setting

A resource pack picks an item's model from client state with `select`. A blockstate file can do the
same for a placed block: it names a *block model property* a mod registered, and the model that block
draws follows that property's current value on each player's own client. Use it for a per-player
toggle (a gore setting that shows a raw body part or a sealed case, a high-contrast mode) that must
not become block-state data every player shares.

## Register the property

Register the property once at client startup, in `Hooks::register_block_state_models`, beside any
[custom definition types](../content-mods.md#custom-block-state-definition-types). The callback
receives the client host and answers the property's current value as a string, or `None` for no
answer:

```rust,ignore
fn register_block_state_models(
    &self,
    _context: &RegistrationContext,
    event: &mut RegisterBlockStateModelsEvent<'_>,
) {
    event.register_model_property(Identifier::parse("gore:level").unwrap(), |host| {
        // Read a client setting; any `ClientHost` read works here.
        Some(if gore_enabled(host) { "raw" } else { "sealed" }.to_owned())
    });
}
```

The game asks every property when resources load or reload, never while a section meshes. A callback
that returns `None`, panics or belongs to a disabled mod answers nothing, and each select draws its
`fallback`.

## Select a model in a blockstate file

Put a `sunrise:select` object where a variant or a multipart `apply` names its model:

```json
{
  "variants": {
    "": {
      "sunrise:select": {
        "property": "gore:level",
        "cases": [
          { "when": "sealed", "apply": { "model": "gore:block/part_sealed" } },
          { "when": ["raw", "gory"], "apply": [
            { "model": "gore:block/part_a", "weight": 2 },
            { "model": "gore:block/part_b" }
          ] }
        ],
        "fallback": { "model": "gore:block/part_sealed" }
      }
    }
  }
}
```

- `property` is the registered id. `cases` is a nonempty list; each case's `when` is one value or a
  list of values, and a value belongs to one case only. The first case holding the property's
  current value draws its `apply`, which is what a variant would hold (a model with `x`, `y`,
  `uvlock`, or a weighted list), never another select. `fallback` is required and draws when no case
  holds the value or the property answers nothing.
- Everything else in the file stays vanilla: the variant key still picks the states, and a multipart
  entry's `when` still picks its parts.

A file the game cannot read as one of these is refused whole, with its name and the reason logged:
a missing `property`, `cases` or `fallback`, an empty or duplicated `when`, a select inside a select,
a model id that does not read, or a property no mod registered. The other blocks still load.
The mod package check reports a model a select names that the mod does not ship, as it does for
any variant.

## Change the value

When the setting changes, call `ClientHost::refresh_block_model_properties`. The game asks every
property again; when a value changed it remeshes only the loaded sections holding a block whose
blockstate selects by that property, and every other section keeps its mesh. Call it when the value
changes (a settings screen, a key), not every frame. Blocks drawn outside chunk meshes, such as
falling blocks, read the new value the next time they draw.

## Cost without a select

A blockstate file without `sunrise:select` binds no property and reads no mod. The model catalog
keeps one precomputed flag per state; a state that has no select takes the same path as before, and a
single-model state skips even the flag. Nothing is asked of a mod when no pack file selects by a
property.

## Not covered yet

A select changes the chunk meshes and the other draws that read the model catalog's seeded
choice (falling blocks, minecart contents). It does not reach an item's own model, which already
selects by client state with [`select` item model properties](../items/item-model-values.md), and
a property cannot read the block's position or neighbours yet: it answers one value per client.
