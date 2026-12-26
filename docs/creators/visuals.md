# Making visuals for Starling

Shader packs and resource packs for Starling, which plays on phones. A pack that runs well on a mid-range phone
runs well everywhere; one made for a PC graphics card often doesn't run at all. This page says how to build for the
phone, how to test, and how to publish in the **#visuals** forum. Mods are in [mods.md](mods.md).

## Where packs go

- Starling keeps its files in a `Starling` folder on the phone's storage (`StarlingPreview` for the Preview), which
  any file manager opens: shader packs in `Starling/shaderpacks`, resource packs beside them. The **Open Pack
  Folder** buttons open it, and opening a `.starling` file with Starling adds the packs in it.
- Shader packs are picked in **Options > Sunrise Settings > Shaders**, with their options on the Shader Options
  page. Resource packs in **Options > Resource Packs**, as in Java Edition.

## Shader packs

### The format

Write packs in the **Iris/OptiFine format**: a `shaders/` folder with `shaders.properties` and the `gbuffers_*`,
`shadow`, `composite` and `final` programs. Starling translates them when they load, so the same pack also runs on
Iris and OptiFine on a PC. (Sunrise's own WGSL packs load too, but few people write them.)

Start from **Starling Visuals**, Starling's own pack, MIT like Starling:
[`packaging/shaderpacks/starling-visuals`](../../packaging/shaderpacks/starling-visuals). It is laid out to be read:

- `shaders/program/*.glsl` hold the code; the `.vsh`/`.fsh` files beside `shaders.properties` only include one
  of them with a few `#define`s, so terrain, water, entities, the hand and clouds share one lighting path
  (`program/lit.glsl`).
- `shaders/lib/settings.glsl` holds every option as `#define NAME value // [choices]` (or a `const` for
  `shadowMapResolution` and `shadowDistance`). `shaders.properties` lists them in `screen` and `sliders`, which is
  what the Shader Options page shows.
- `shaders/block.properties` gives block ids to the blocks the pack treats apart: `block.10001` water,
  `block.10002` plants that sway.

### The phone's budget

A phone's GPU is fast at drawing geometry and slow at reading and writing whole screens: every full-screen pass
costs the same however simple it is, and the phone gets hot and slows down within minutes when a pack keeps it
busy. What Starling Visuals does, and what to do in yours:

- **Few full-screen passes.** Starling Visuals has two: `composite` (sky and haze) and `final` (bloom, sun rays and
  the colour curve). Put effects that read the same buffers in one pass instead of a pass each; every `deferred`
  and `composite` stage you add is a whole screen more.
- **A small shadow map.** 1024 at a distance of 64 blocks by default (`shadowMapResolution` 512 to 2048,
  `shadowDistance` 32 to 128). The shadow pass draws the world a second time from the sun, so its size and
  distance are the most expensive numbers in a pack. Use `shadowHardwareFiltering` and few taps
  (`SHADOW_FILTER` 4).
- **Cheap blur and rays.** Bloom reads the mipmaps of `colortex0` (`colortex0MipmapEnabled`), the scene at ever
  smaller sizes, instead of a wide blur. Sun rays take 10 samples (6 to 16 in the options) from a small mipmap,
  not the full screen.
- **Expensive effects off by default.** Screen-space reflections, ambient occlusion, volumetric fog and clouds,
  and anything with a loop of many samples per pixel: offer them as options, off, and say in the option's name
  that they are heavy.
- **One sky and one lighting path.** `skyRadiance` in `lib/common.glsl` gives the sky's colour for a direction,
  and the sky, the haze and the light the sky casts all call it; every world program includes `program/lit.glsl`.
  Fewer, shared programs are also fewer for Starling to translate when the pack loads.

### Profiles and Auto

Give the pack **profiles** in `shaders.properties` (`profile.LOW = ...`, `profile.MEDIUM = ...`), including a
cheap one. Starling's **Auto** profile chooses among them for the phone:

- It ranks the pack's profiles by what they turn on (their cost), not by their names. On a strong phone it takes
  the second lightest when the pack has three or more; on others, the lightest.
- It caps `shadowMapResolution` at 1024 (512 on weak phones) and `shadowDistance` at 64, unless the player set them
  on the Shader Options page.
- It draws the world of most packs at a part of the screen's resolution (half on a strong phone, 40% and 30% on
  weaker ones) and has the terrain draw its depth first. Light packs keep the player's resolution: Starling
  Visuals and MakeUp, and from the next Preview (Sunrise sync 3) any pack whose `shaders.properties` says

  ```properties
  starling.light = true
  ```

  Starling's own key, which Iris and OptiFine ignore. Say it only of a pack that is light on its own lightest
  profile: players on weak phones get the full resolution with it.

So the cheap profile is what most players see. Make it look good.

### Testing

- Turn on the **stats overlay** (FPS, memory and temperature) and play for ten minutes, not one: a phone slows
  down as it heats up.
- Test on a weak phone, not only on yours: a Mali-G52 or a PowerVR phone shows what a mid-range Snapdragon hides.
- Look at day, night, rain, underwater, caves, the Nether and the End.
- Test with the graphics API (in the launcher) on Vulkan and on OpenGL ES: some phones play on OpenGL ES, or fall
  back to it after a driver crash. There a program the GPU refuses is skipped, and a pack missing
  `gbuffers_terrain`, `composite` or `final` doesn't run at all (the chat says why). Keep to what GLSL ES has: no
  `noperspective`, for example. **Options > Diagnostics** exports the log, with each program skipped and why.

## Resource packs

Java Edition resource packs (`pack.mcmeta`, `assets/...`) work as they are, server packs too.

- **How many block textures.** Block textures go into GPU texture arrays: 8 arrays, each as deep as the GPU allows.
  A Mali-G52 allows 256 layers per array, about 2048 block textures in all; a pack with more doesn't load there,
  and the log says `GPU supports 256 texture layers per array; ... block textures need more than the 8 arrays ...`.
  Packs with many variants per block (connected textures, random variants, animations) reach that first.
- **Resolution.** Each doubling of a texture's size takes four times the memory, and a phone's GPU shares the
  phone's memory. 16x and 32x play everywhere; offer 64x and above as a separate download and say it is for strong
  phones.
- **Testing.** The stats overlay shows memory too. Load the pack on a phone with 4 GB and play for a while.

## Publishing in #visuals

One post per pack, with the tags that fit: **Shader pack** or **Resource pack**, **Released** or **Work in
progress**, **Original** or **Port**, **Free** or **Paid**. In the post:

- what it looks like (screenshots) and what it changes;
- the phones you tested it on and the FPS you saw, and which Starling version;
- the download link and the license;
- for a **port** of someone else's pack: only when its license allows it, with credit and a link to the original.

Asking for a pack goes in #general, not in #visuals. Questions go in #help.
