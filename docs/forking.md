# Forking: Sunrise's extras and this fork

Upstream introduced a `sunrise-extras` Cargo feature in
horizon-rust/horizon#12055 to group its cosmetics, emotes, presence, server-list
promotions and settings pages. This fork deliberately differs: excluded features
are removed, not compiled behind a switch.

Cosmetics, emotes, the Wardrobe and the Shop, partner ads, sponsor links and the
official server are not part of this fork: Sunrise has no paid features, shop or
ads. No Cargo feature restores them, and the engine has no hook to draw them: the
player-model hooks cosmetics used (name decorations, the player-list mark, meshes
and poses on player models, the camera pull) were removed with them. CI's public-tree check
(`tools/check_public_tree.py`, run by `verify-static`) fails a branch that
brings back `crates/sunrise-cosmetics`, the game's `cosmetics` module,
`crates/sunrise-official-servers`, the
launcher's `partner`, `shop`, `wardrobe` and `wardrobe_page` sources, or
the launcher's `sculk-*` assets (in sunrise-launcher, which has its own check). It looks at the current tree, not at history, so the
commits from before the removal stay allowed. The Mods page
remains available in every desktop build, with or without the extras; Sunrise Settings is an
extra (below). Disabling audio does not hide mod management.

## Build features

The game's default features are `client`, `audio` and `sunrise-extras` (`sunrise-extras` brings
`friends`, Play with Friends). Each is chosen when the game is compiled; none is a switch a player
or a launcher argument turns on or off. The four builds:

| Build | Command |
|---|---|
| Official desktop | `cargo build --release -p sunrise-official` |
| Mod desktop (vanilla plus the mod platform) | `cargo build --release -p sunrise-game --no-default-features --features audio` |
| Official dedicated server (the released one) | `cargo build --release -p sunrise-game --no-default-features --features sunrise-extras` |
| Mod dedicated server (vanilla plus the mod platform) | `cargo build --release -p sunrise-game --no-default-features` |

A server has the extras when it is built with `sunrise-extras`, which needs no `client`: `/pregen`
and `sunrise-pregen`. A server built without it has neither. Neither build introduces a telemetry
placeholder or an official-build promotion in the options screen.

Some of Sunrise's own settings are not extras, so every build has them:
- `sunrise-ctl` and agent control: `--control`, and No AI and Agent Control in `sunrise-extras.txt`
  ([agent-control.md](agent-control.md)). A desktop build without the feature still reads and parses
  the file but applies only those two lines, and never writes it; a server reads them in every build.
- Parallel Tick and the worker settings (workers, battery mode), which are speed-ups, each off by
  default (Parallel Tick Off, the machine's worker count, battery mode off). A desktop build without
  the feature skips `sunrise-graphics.txt` and writes neither file, so it doesn't read or save them;
  a dedicated server reads them in every build, a client-enabled binary started with `--dedicated`
  too, as a launch picks its settings reader once by its role. Every tick stays serial for now, whatever they say,
  while typed hook dispatch is integrated (`sunrise_sim::parallel`): Parallel Tick,
  `SUNRISE_PARALLEL_TICK` and `sunrise-ctl parallel-tick` change nothing yet. A dedicated server
  takes the worker settings from `sunrise-graphics.txt`; its `parallelTick` line is read but not
  applied, and its status reports no Parallel Tick. On the desktop they are among the renderer
  overrides a renderer-controls mod turns on (`Graphics::vanilla_effective`), which a build without
  the feature takes none of, so there they stay at their defaults unless `sunrise-ctl
  parallel-tick` or `SUNRISE_WORKER_THREADS` set them.

## Modding and rendering

| Extra | Where it lives | The gate |
|---|---|---|
| The "Start Sunrise from the launcher" screen of a game without its prepared files, with its Download button (`get_the_game` hook) | crate `sunrise-official` | registered only by the official executable (`sunrise-official`); sunrise-client's own executable has none |
| Sunrise Settings (Gameplay, Extras, AI Agent) and the pages Sunrise's own crates add (`Page::Added`) | `options_ui.rs` (`Page::Sunrise` and below), `extras_ui.rs`, `extras.rs`, `chat_options.rs`, `game/extras.rs` and `game/extras/`, `extras_hud.rs` | the Options screen shows vanilla's greyed Telemetry Data instead, and the pause menu has no row for an added page; the Mods button stays (`options_ui::sunrise_extras()`) |
| The Mods screen's Sunrise row (name, version, authors, licence, links) (`sunrise_platform::mod_rows`) | crate `sunrise-official` | registered only by the official executable (`sunrise-official`); sunrise-client's own executable lists Minecraft and the mods only |
| Auto-reconnect ([extras.md](extras.md)) | crate `sunrise-reconnect` | registered only by the official executable (`sunrise-official`); sunrise-client's own executable has none |
| Discord Rich Presence and its switch | crate `sunrise-discord` | registered only by the official executable (`sunrise-official`); sunrise-client's own executable has none |
| Play with Friends | hosting: `game/friends.rs`, `game/friends/screen.rs`; joining: crate `sunrise-friends` (`game`) | hosting: the `friends` feature (`game/friends_off.rs` stands in); joining: only the official executable registers it ([layers.md](layers.md#how-a-sunrise-crate-plugs-in)) |
| The anonymous "I'm playing" ping | crate `sunrise-heartbeat` | not in sunrise-client at all: only the official executable (`sunrise-official`) registers it ([layers.md](layers.md#how-a-sunrise-crate-plugs-in)) |
| The performance overlay (frames per second, frame times and their graph) and its Performance Overlay row on Sunrise Settings' Gameplay page | crate `sunrise-perf-overlay` | not in sunrise-client at all: only the official executable (`sunrise-official`) registers it ([layers.md](layers.md#how-a-sunrise-crate-plugs-in)) |
| Sunrise's own settings: `sunrise-extras.txt` (every extra, PvP & HUD, the shader pack key K; not No AI and Agent Control) and `sunrise-graphics.txt` (TAA, FXAA, HDR, shader packs, culling, budgets) | `settings.rs` (`Settings::load` and `save`), `extras.rs` (`Extras::vanilla`), `graphics.rs` (`Graphics::vanilla_effective`) | none applies: each stays at its vanilla value whatever the file says, no renderer override takes effect even with a renderer-controls mod linked, no shader pack runs, vanilla's graphics backend is options.txt's `preferredGraphicsBackend`, and the files stay on disk byte for byte, never written, so a build with the extras finds them as they were (`tests/vanilla_settings.rs`); a settings store with a file of its own (`sunrise-<name>.txt`) still loads and saves (`tests/own_store_files.rs`) |
| Sunrise's own commands: `--pregen`, the Pregeneration setting and a server's `sunrise-pregen` (`/pregen`) | `cut_layout/game.rs` (`run_with`), `sunrise-command` (`vanilla::set_sunrise_commands`), `dedicated/mod.rs` | none: `--pregen` is still parsed (`launch_options.rs`, which has no such feature), then cleared with a message, and `set_sunrise_commands` turns no command on |
| Sunrise's switches: `SUNRISE_SHADER_PACK`, `SUNRISE_HDR_OUTPUT`, `SUNRISE_HDR_DISPLAY`, `SUNRISE_HDR_DEBUG`, `SUNRISE_HDR_FRAME`, `SUNRISE_FLAT_DRAWS`, `SUNRISE_VISBUFFER`, `SUNRISE_GPU_CULL`, `SUNRISE_RAY_TRACING`, `SUNRISE_RT_CHUNKS`, `SUNRISE_GRAPHICS_API`, `SUNRISE_OFFLINE_SKIN`, `SUNRISE_OFFLINE_SKIN_MODEL`, `SUNRISE_OFFLINE_CAPE` | `options_ui::extras_env` and `extras_env_os` (sunrise-client-render) | not read: the code that reads them is not compiled |
| Sunrise's key (the shader pack toggle, K) | `extras.rs` (`KEYS`, `Extras::for_build`), `options_ui/layout.rs` (Key Binds), `shader_packs.rs` (`shader_pack_key_press`) | Key Binds lists no Sunrise key, Reset and Reset Keys bind none, and no key toggles a shader pack |
| Renderer controls a renderer-controls mod sets (`apply_render_controls`) | `client_options_client.rs` | none takes effect |
| A render distance past vanilla's 32 from `--render-distance` or `--radius` | `settings.rs` (`override_render_distance`) | capped at 32 |
| A built-in mod's opt-in carried from Sunrise's own files (`legacy_enabled_from`) | `sunrise-mod-host` (`carry_legacy_builtin_opt_ins`) | none is carried |
| An extra's setting through `sunrise-ctl` (`gpu-culling` with a value) | `game/runtime/control.rs` | refused; without a value it still reports |
| Sunrise's pages through `sunrise-ctl options` (shader packs, extras, Sunrise Settings, agent; the mod platform's Mods pages stay open) | `game/runtime/control.rs`, `options_ui.rs` (`Page::is_vanilla`) | refused |

Credits & Attribution then says where the official build is (`sunrise.plain.official`).

The mod list (`sunrise-mods.txt`: which mods are on, and their keys) is the mod platform's, not an extra: every
build that can load mods reads and writes it, with or without the feature.

Shader packs and HDR are extras because they change the picture, like TAA, FXAA and
Fullbright. A resource pack's core shaders (`assets/minecraft/shaders/core/`) are vanilla's own
mechanism and still apply in a build without the feature.

`options_ui::sunrise_extras()` is a constant, `cfg!(feature = "sunrise-extras")`: a build without the
feature has no switch to turn the extras on. The desktop's Extras files are gated through that constant,
while the switches' readers `extras_env` and `extras_env_os` are gated by `#[cfg(feature = "sunrise-extras")]`. `--pregen` is the exception: it is still
parsed (`launch_options.rs`) and then cleared with a message, and `set_sunrise_commands` turns no
command on. Where a branch picks between
the extra and vanilla's behaviour, both sides compile and the constant leaves only one in the game.

Tests that hold for one build only say so (`#[cfg(feature = "sunrise-extras")]` or its `not`): `cargo
test -p <crate>` without the feature runs the vanilla ones, and with `--features sunrise-extras` the
extras ones. A workspace run turns the feature on for every crate, so run the no-extras build on its
own (`cargo test -p sunrise-client --no-default-features --features client,audio`).

`grep -rn sunrise-extras crates/` lists every gate. To remove an extra for good, delete its files from
the table and the lines its gate guards.

## Not behind the feature

- The launcher (`https://github.com/sunrise-org/sunrise-launcher`) holds its themes, the telemetry consent and updates. A build of the game alone has none of them; without the
  launcher's consent the game keeps no crash or performance report (docs/telemetry.md).
- The mod runtime: nothing installs a mod without the launcher, so it stays idle.
- The `sunrise` brand reply to a Sunrise server, for its protocol extensions (`net.rs`).
- Agent control (`--control`, `sunrise-ctl`), with vanilla's pages only, and controllers.

## Microsoft sign-in in a fork

Sunrise's Microsoft sign-in runs under one Azure app registration, whose client ID release builds
read from the repository variable `SUNRISE_MSA_CLIENT_ID` (docs/microsoft-account.md). That
registration, and Mojang's approval of it for the Minecraft services, are for Sunrise's own builds
only. They do not pass to forks, ports or derived launchers, whatever their licence.

- A fork, port or derived launcher that signs players in registers its own Azure app and applies for
  its own approval from Mojang/Microsoft (the App ID review in docs/microsoft-account.md).
- Its builds must not ship, embed, download or otherwise fetch Sunrise's client ID, and must not tell
  players to set `SUNRISE_MSA_CLIENT_ID` to it. Sign-ins made with it would appear to Microsoft and
  Mojang as Sunrise's, which the project does not accept.
- Sunrise's licence ([LICENSING.md](../LICENSING.md)) covers the code, not the app registration: copying the code
  gives no right to use Sunrise's client ID.
- Sunrise may restrict, rotate or revoke its client ID at any time, which breaks every build that
  uses it, and reports misuse to Microsoft, Mojang and the hosting platform.

A build made from source without a client ID of its own says that sign-in is not configured; that is
the expected state for a fork until its own app is approved.
