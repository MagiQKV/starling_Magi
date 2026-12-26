<!-- Written by tools/creator_api_changes.py from crates/sunrise-mod-vocab/changes/. Don't edit by hand. -->

# Mod API changes by update

What each Starling update changed in the mod API it builds on (Sunrise's), and how to update a mod for
it. Each update has a page with one line per Sunrise change record: the names it touches, **what to do**,
and why it changed.

## Updating a mod for a new update

1. Open the update's page below and search it (`Ctrl+F`) for every hook, event, type and handle your mod
   uses. Names are written as `kind:Name`, for example `hook:...`, `event:...`, `type:...`,
   `handle:Type::method`.
2. Lines under **May need a change in your mod** say what to do in bold. Do it, or read the linked record
   when the line says so.
3. Native mods (with Rust code) are rebuilt against the SDK of the update they run on, even when nothing
   they use changed: `cargo sunrise-mod build`, or Compile in the app (see
   [`starling-native-mods.md`](../starling-native-mods.md)). Content-only mods (data and assets) only change
   when a line names something they use.
4. Test it in the new Preview and say in your post in #p-mods which update it was built for.

## Updates

- [Next Preview (Sunrise sync 3)](api-changes/sunrise-sync-3.md): Sunrise `ed6772e2118` → `40574922ba3`, 120 records, 76 that may need a change.
- [Preview 2026.11.28 and later (Sunrise sync 2)](api-changes/sunrise-sync-2.md): Sunrise `46c00106def` → `ed6772e2118`, 400 records, 286 that may need a change.

## Earlier

The Previews of 23 Nov 2026 were the first on Sunrise (base `46c00106def`). Mods made for Horizon's API
move to Sunrise's as [`starling-native-mods.md`](../starling-native-mods.md) says. Every record, older ones
included, is in [`crates/sunrise-mod-vocab/changes/`](../../crates/sunrise-mod-vocab/changes/).
