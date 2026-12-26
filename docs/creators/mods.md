# Making mods for Starling

Starling is built on [Sunrise](https://github.com/sunrise-org/sunrise), so its mods are Sunrise mods: the same API,
the same `cargo sunrise-mod` tool and the same `.smod` package, published to the same registry. This page is the way
in for a mod maker who wants the mod to play well on a phone, and to keep it working as Starling updates. Shader and
resource packs are in [visuals.md](visuals.md).

## Two kinds of mod

- **Content mods**: blocks, items, recipes, loot, models and textures, as data and assets. Nothing compiles, and
  they run on every phone Starling runs on.
- **Native mods**: Rust code that hooks the game, for behaviour data can't describe. On Starling they run on 64-bit
  ARM phones: the player installs the mod and taps **Options > Mods > Compile**, and Starling's build service makes
  a library of the game with the mods in it, for that exact Starling. After each Starling update they compile
  again. How that works: [starling-native-mods.md](../starling-native-mods.md).

Use a content mod when it is enough: it works on more phones, needs no Compile and rarely needs a change when the
API does.

## Getting started

The Sunrise modding book, [`docs/modding/src`](../modding/src/SUMMARY.md), is the guide; read it in this order:

1. [Install the mod tool](../modding/src/start/install-tool.md) (`cargo sunrise-mod`).
2. [How a mod works](../modding/src/concepts/how-mods-work.md): the folder, the manifest, the `.smod`.
3. [Your first content mod](../modding/src/start/first-content-mod.md), then
   [your first native mod](../modding/src/start/first-mod.md) and [writing hooks](../modding/src/start/writing-hooks.md).
4. The how-to pages for what your mod adds (items, entities, the client and rendering...), and
   [publishing](../modding/src/how-to/publish.md).

[wrench](../../native-mods/wrench) is a small native mod to read alongside.

## Making it play well on a phone

A phone has a fraction of a PC's processor, and it slows down further as it heats up. What a mod does every tick
or every frame is what players feel:

- **Hooks that run every frame or tick** (drawing, HUD, input, ticks): do the least you can there. No file or
  network access, no allocating new collections each call, no searching the whole world or every entity; work out
  what you need once (at load, or when it changes) and keep it.
- **Spread heavy work.** Something that must scan many blocks or entities can do a part each tick instead of all of
  it in one.
- **Draw little.** Each extra quad or model in a drawing hook is drawn every frame; a HUD that redraws text every
  frame costs more than one that changes when its value does.
- **Textures count.** Block textures from mods share the GPU's texture arrays with the resource pack; a weak GPU
  holds about 2048 in all (see [visuals.md](visuals.md#resource-packs)). Keep them 16x or 32x.
- **Permissions.** A native mod that records sound needs the microphone: Starling finds it in the mod's source, says
  which mod wants it and asks the player. Today the microphone is the only permission a mod gets this way.

## Testing on Starling

- Sunrise mods run on the **Starling Preview**, the Starling on Sunrise, from the
  [releases page](https://github.com/starling-client/starling/releases); it installs beside the release.
- Open the `.smod` (built by `cargo sunrise-mod build`) with Starling, or install it from the catalog. A native mod
  then needs **Options > Mods > Compile**; a mod that doesn't build is left out while the others play.
- Turn on the **stats overlay** (FPS, memory and temperature) and play with the mod for ten minutes on a mid-range
  phone, beside a world without it.
- When something goes wrong, **Options > Diagnostics** exports a ZIP with the log; attach it when you ask in #help.

## Publishing

`cargo sunrise-mod release` publishes the mod to Sunrise's registry ([publishing](../modding/src/how-to/publish.md)),
and Starling's catalog lists what is there. Then post it in **#p-mods**: what it does, screenshots, whether it is
a content or a native mod, the phones and Starling version you tested on, the link and the license. A **port** of a
mod from another loader goes there too, only when the original's license allows it, with credit.

## When Starling updates

Each Starling update that moves to a newer Sunrise can change hooks, events and types. **[api-changes.md](api-changes.md)**
lists, per update, every change to the mod API: what was renamed or removed, what it became, why, and what to
change in a mod. Native mods are rebuilt for every update anyway (Compile does it on the phone); check the update's
page for the names your mod uses before you release a new version.

Mods made for the older hooks of Horizon and Starling 0.8 are adapted when they compile, as
[starling-native-mods.md](../starling-native-mods.md#the-build-native_buildsh) describes; a new mod should use
Sunrise's current hooks.
