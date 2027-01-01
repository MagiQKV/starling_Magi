# Code map for agents

Crate ownership, subsystem file map, symbol lookup, and refactor checklists moved out of [AGENTS.md](../AGENTS.md) so the always-loaded agent guide stays concise. Feature → files → harness for the hottest areas: [architecture.md](architecture.md).

## Crates

Game workspace (root `Cargo.toml`); `crates/sunrise-telemetry-server` is a separate workspace, and the launcher is its own repository, [sunrise-org/sunrise-launcher](https://github.com/sunrise-org/sunrise-launcher).

| Crate | Owns |
|---|---|
| `sunrise-client` | Library shell for window and dedicated startup, the integrated-server wiring, allocator and joined tests. `src/lib.rs` exposes `src/entry.rs`, `src/game_facade.rs` and `src/cut_layout/game.rs`. The `client` feature enables the desktop side and the `sunrise-client-lib` re-exports. |
| `sunrise-client-lib` | Reusable client systems, `sunrise-ctl` and client probes. Its manifest points to `crates/sunrise-client/src/client_lib.rs` and the tool and test sources alongside it. It sits below client gameplay. |
| `sunrise-gameplay` | Logical server (`ServerGame`): world and entity ticks, player turns, world writes, commands, saves, tracking, LAN and dedicated hosting. `src/game/administration/game_tests.rs` and the handlers in `src/game/administration/commands/` implement vanilla GameTest. |
| `sunrise-client-gameplay` | `ClientGame`: the window loop, rendering and screen glue, input and sound, remote packets, client prediction, and client mod hooks. |
| `sunrise-gameplay-common` | `CommonGame`, shared types and behaviour, and the `SideGame` traits used by both sides. |
| `sunrise-sim` | LAN transport and hub, raw payloads and item sync, mob and motion code, entity NBT and saves. |
| `sunrise-level` | World and runtime chunks, lighting and chunk streaming, level block entities, collision queries and portable level data. |
| `sunrise-items` | Blocks and items below gameplay: `blocks.rs` (block facts), `items.rs`, `item_data.rs` (components), `enchant.rs`, `cooldowns.rs`, `bundle.rs`, `item_nbt.rs`. Re-exported as `sunrise_client::items`... |
| `sunrise-command` | Command parsing (Brigadier): the vanilla tree, argument types, selectors, suggestions, the tree's network form. Re-exported as `sunrise_client::command` |
| `sunrise-game-data` | Portable game data below commands and gameplay, used by client and server: `text.rs`, `lang.rs`, `snbt.rs`, `nbt_path.rs`, `component.rs`, `scoreboard.rs`, `bossbar.rs`, `gamerules.rs`, `block_entity_nbt.rs`, registry/particle/sound tables. Re-exported under the old paths (`sunrise_client::text`...) |
| `sunrise-client-input` | Key bindings and key names, toggle keys, mouse options, controller settings and glyphs, the clipboard, window options (`keybinds.rs`, `gamepad.rs`, `mouse.rs`, `window.rs`...). Re-exported under the old paths |
| `sunrise-client-render` | The client's world data, rendering and screens (chunks, meshing, light, streaming, `gfx`, HUD, menus, settings): its modules (`ls crates/sunrise-client-render/src`), which sunrise-client re-exports under the same paths. Nothing in it reaches gameplay |
| `sunrise-stage` | Prebuilt game staging, SDK surface export and comparison, and standalone mod source scans (`surface`, `surface-diff`, `uses`, `fits`) |
| `sunrise-mod-vocab` | Source of truth for the public mod API (engine, portable; imported by engine crates as `mod_api`): host area traits in `src/host/` (named `<Area><Tier>`), hooks in `src/hooks/`, domain types, and `pub const` limits. Re-exported via `OUT_DIR/mod_api_exports_root.rs`. |
| `sunrise-mod-api` | Platform facade re-exporting `sunrise-mod-vocab` (`mod_vocab::*`), plus registration, parts and namespace authority (`src/load_state.rs`, `src/parts/owned_namespaces.rs`). |
| `sunrise-mod-api-gen`, `sunrise-mod-surface`, `sunrise-game-discovery` | Build-time generator for `Host`/`ServerHost`/`ClientHost` forwarders, `fire_<hook>`, `GoalCx`, mixins/loops and `surface.json`; `surface.json` schema/hashing; `game/` module and hook discovery. |
| `sunrise-mod-host` | Platform mod loader (registers the Mods title button via `sunrise-hooks`). |
| `sunrise-mod-runtime` | Engine-independent mod attachment storage, query index and generic registry slot tables; depends only on `sunrise-core` |
| `sunrise-world` | Vanilla world data with no gameplay loop: NBT, regions, chunks, `datafix/`, `worldgen/`, `level/` (server-side block behaviour, ticks, redstone), entity physics, items, effects, food, damage. Depends on `sunrise-mod-vocab`. Runtime `World` and `Chunk` live in `sunrise-level`. |
| `sunrise-border` | Engine crate for world-border math, with only `sunrise-core` as a dependency (not listed in `portable.crates`). |
| `sunrise-core` | Simulation primitives: Java `Random`s, `jmath` (HotSpot-exact `Math`), positions, noise, density, paletted storage, `version.rs` (the pinned version) |
| `sunrise-protocol` | Network protocol 777: codecs, framing, encryption, `packets/{handshake,status,login,configuration,play}.rs`, `entity_data.rs` |
| `sunrise-assets` | Resource decoding: block-state and item models, baking, atlases |
| `sunrise-prepare` | Builds `.local/sunrise-client/26.3` from the player's own Minecraft install (runs the Java exporters) |
| `sunrise-server` | `sunrise-server`: `server.toml`, CLI, supervisor of the headless game ([hosting.md](hosting.md)) |
| `sunrise-server-files` | `server.properties`, eula, ops/whitelist/bans, usercache |
| `sunrise-java-properties` | `java.util.Properties` load/store and the JDK date text, standard library only; used by `sunrise-server-files` |
| `sunrise-friends`, `sunrise-relay` | Play with Friends: invite codes, encrypted tunnel, the relay ([play-with-friends.md](play-with-friends.md)) |
| `sunrise-mod-package`, `cargo-sunrise-mod` | Content mods (`.smod`: manifest, content fence, no code), the registry index and `.spack`, and `cargo sunrise-mod` (`new`, `build`, `run`, `check`, `publish`, `registry`, `native-build`) ([modding/](modding/src/introduction.md)). Code mods are native, built by the launcher ([modding/src/how-to/native-mods.md](modding/src/how-to/native-mods.md)) |
| `sunrise-native-build` | Native mods compiled against a signed prebuilt SDK: the launcher's build, and `cargo sunrise-mod native-build`'s JSON contract that every `sdk-<build id>` ships ([modding/src/reference/sdk/08-native-build.md](modding/src/reference/sdk/08-native-build.md)) |
| `sunrise-port-pack` | Porting Java modpacks ([modpacks.md](modpacks.md)) |
| `sunrise-proxy` | Shared proxy selection and connection pools for CLI downloads |
| `sunrise-connected` | Connected textures whatever file declares them: the neighbour geometry, the format-neutral `Rule` (OptiFine's and mods' both fill it) and its `table` method. Read by `sunrise-client-render`'s `connected.rs` and the mesher, and by `sunrise-optifine`; a mod's files are `assets/<mod>/sunrise/connected/` ([modding/src/how-to/client/connected-textures.md](modding/src/how-to/client/connected-textures.md)) |
| `sunrise-optifine` | OptiFine-format pack files below every feature that reads them: `.properties`, the name/range/block matchers, paths and `optifine/` folders, and custom entity models (`cem/`: `.jem`/`.jpm` parsing and baking) |
| `sunrise-polytone` | Polytone-format pack files (`assets/*/polytone/`), read clean-room from the public wiki: targets, biome and dimension modifiers and their environment attribute layers |
| `sunrise-shader-api` | Sunrise's own WGSL shader packs ([docs/api/shaders.md](api/shaders.md)): `sunrise-shaders.toml`, the `.sshader` package; shared by the game, the launcher and the registry |
| `sunrise-shaders` | Shader packs (the `shaders/` folder format), rebuilt clean-room from a written spec of the format; no wgpu |
| `sunrise-theme` | Design tokens and fonts for the launcher, the game's own menus and the website |
| `sunrise-perf-format` | The `.hzperf` capture contract ([perf-platform.md](perf-platform.md) §3): `proto/sunrise/perf/v1/capture.proto`, its generated types, the gzip writer and its thread. No Sunrise dependencies; nothing in the game reads a capture |
| `sunrise-telemetry`, `sunrise-telemetry-server`, `sunrise-bench` | Opt-in data collection, its ingest server, the benchmark report format |
| `sunrise-addresses` | Every built-in address of an outside service vanilla doesn't contact (Sunrise layer; [layers.md](layers.md#built-in-addresses)) |
| `sunrise-system` | The machine the game runs on (OS, CPU, memory, drive, power, GPU maker and memory), for the crash report, the renderer's GPU info and telemetry |
| `sunrise-platform` | The platform's public API: what the Sunrise layer may use of the engine ([layers.md](layers.md)); re-exports `sunrise-system` today |
| `sunrise-hooks`, `sunrise-game`, `sunrise-official`, `sunrise-heartbeat` | The layer seam: `sunrise-hooks` is the engine→platform/Sunrise static extension seam (title buttons, settings, HUD, lang, shutdown — **not** the mod API); `sunrise-game` is the thin playable executable (`src/main.rs`, `[[bin]] test = false`); `sunrise-official` is the shipped `sunrise-client` executable registering Sunrise's in-game parts; `sunrise-heartbeat` is the first of them ([layers.md](layers.md#how-a-sunrise-crate-plugs-in)) |
| `sunrise-reconnect` | Auto-reconnect: its switch, its policy and backoff, on the engine's connection hooks; registered by `sunrise-official` ([extras.md](extras.md)) |
| `sunrise-dualsense`, `sunrise-threads`, `sunrise-release-sign`, `sunrise-bots`, `xtask` | DualSense output, thread priorities, signed release checksums, load-test bots, repo tasks |
| [sunrise-org/sunrise-launcher](https://github.com/sunrise-org/sunrise-launcher) | GPUI launcher, in its own repository (moved there with its history, 2026-11-18): make launcher changes there. `launcher-bridge.yml` signs that repository's releases with this repository's release key and publishes them there and here as `launcher@X.Y.Z`, for launchers installed from here |

Other top-level folders: `tools/` (harnesses and dev scripts), `tests/` (Python unit tests: `python3 -m
unittest discover -s tests`), `mods/sunrise/src/test/java/dev/sunriselab/parity/` (Java oracles),
`docs/`, `.github/workflows/`. The website (playsunrise.net) is `frontend/site` in the private sunrise-org/sunny: its build
reads `README.md`, `docs/api/`, `roadmap/roadmap.json` and `crates/sunrise-theme/tokens.css` from main.

## Gameplay and client files by subsystem

Paths in the table are relative to each crate's `src/`.
**Server** = `sunrise-gameplay`, **Client** = `sunrise-client-gameplay`, **Common** = `sunrise-gameplay-common`,
**Shell** = `sunrise-client` (also the source tree for `sunrise-client-lib`), **Sim** = `sunrise-sim`,
**Level** = `sunrise-level`, **Render** = `sunrise-client-render`, **Input** = `sunrise-client-input`.

| Subsystem | Files |
|---|---|
| Game loop, tick, frame | Shell `cut_layout/game.rs` (`run_with`); Client `game/runtime/window_handler.rs` (`window_event`, `about_to_wait`), `game/game_client.rs` (`render_frame`); Server `game/world/levels.rs` (`tick_server`), `game/world/level_tick.rs` (`tick_world`); Sim `clock.rs`; Level `spans.rs` |
| Rendering | Render `gfx.rs` (`Renderer::render`), `gfx/renderer_construction.rs` (`Renderer::new`), `gfx/`, `particles.rs`, `block_entity_render.rs`, `camera.rs`; Shell `item_render.rs`, `first_person.rs`; Client `game/interface/render_tick.rs`, `game/interface/item_draw.rs`, `game/interface/screen_backgrounds.rs` |
| Chunks, streaming, light | Level `world.rs`, `chunk.rs`, `chunk_map.rs`, `chunk_streamer.rs`, `light.rs`; Render `streaming.rs`, `mesher.rs`; Sim `vanillagen.rs`, `ticket_levels.rs`; Server `game/world/world_loading.rs`; Client `game/world/world_update.rs` |
| World generation | `crates/sunrise-world/src/worldgen/` (terrain, features, structures and carvers); Sim `vanillagen.rs` (binds the generator) |
| Block behaviour | `crates/sunrise-world/src/level/` (block updates, redstone, placement, interactions); Server `game/blocks/block_ticks.rs` (`tick_blocks`), `game/blocks/block_entity_ticks.rs`; Level `block_entity_ticks.rs` (ticker state) |
| Mobs | Sim `mobs.rs`, `mobs/` (AI, goals, paths, species and spawn rules); Server `game/mobs/creatures/mod_server.rs`, `game/mobs/natural_spawning.rs`, and the family modules in `game/mobs/`; Shell `mobs/render.rs` |
| Other entities | Sim `entities.rs`, `projectiles.rs`, `entities/arrows.rs`; Server `game/entities/` (boats, stands, paintings, frames, TNT and explosions); Common `game/entities/entity_types.rs`; Client `game/network/remote_objects.rs`, `game/network/remote_projectiles.rs`, `game/network/remote_vehicles.rs` |
| Player actions | Server `game/items/use_hand.rs`, `game/items/using_item.rs`, `game/entities/melee.rs`, `game/blocks/block_breaking_server.rs`; Common `game/items/item_actions.rs`; Client `game/items/hand.rs`, `game/blocks/block_breaking.rs`; Sim `motion.rs`; Level `collisions.rs`; item definitions in `crates/sunrise-items/src/` |
| Inventory and containers | Sim `menu.rs`, `crafting.rs`, `recipe_book.rs`, `stations.rs`, `merchant.rs`; Client `game/interface/menu_clicks_client.rs`, `game/items/recipe_book.rs`, `game/blocks/stations.rs`; Server `game/blocks/machines/mod.rs`, `game/items/trading.rs`; Shell `container_screen.rs`, `creative.rs` |
| Commands | `crates/sunrise-command/src/` parses and encodes the tree; Server `game/administration/commands/`, `game/administration/functions.rs`, `game/administration/command_blocks_server.rs` execute it; Sim `scoreboard_cmd.rs`, `data_cmd.rs`; `crates/sunrise-game-data/src/scoreboard.rs` |
| UI screens | Common `game.rs` (`Screen`); Shell `title.rs`, `multiplayer.rs`, `cut_layout/game/interface/startup_menu.rs`; Render `ui.rs`, `settings_shell.rs`, `hud.rs`, `hud_kit/`, `pad_glyph.rs`; Client `game/runtime/loading_screen.rs`, `game/interface/`, `game/network/lan_screen.rs` ([UI kit](ui-kit.md)) |
| Multiplayer client | Shell `net.rs` (network thread); Client `game/network/remote/mod_client.rs` (`apply_packet`), `game/network/remote/packets_*_client.rs`, `game/network/remote/tick_client.rs` (`tick_remote`) |
| LAN host / server side | Sim `lan/` (connections, hub, chunks, entities, tracking and player data), `raw_payloads/`, `item_sync.rs`; Server `game/network/lan/mod.rs` (`LanHost`), `game/network/lan_actions/`, `game/network/lan_entities.rs` |
| Integrated server | Server `game/world/integrated.rs`, `game/world/levels.rs`, `game/world/server_travel.rs`; Client `game/world/integrated_client.rs`; Shell `cut_layout/game.rs` (wiring), `cut_layout/game/integrated_pair.rs` (test fixture) |
| Dedicated server | Server `game/runtime/loading_server.rs`, `game/interface/dedicated/mod.rs`, `game/interface/dedicated/status.rs`; Shell `entry.rs` and `cut_layout/game.rs`; see `crates/sunrise-server-files/` and `crates/sunrise-server/` for configuration and supervision |
| Save and load | Server `game/world/persist.rs`, `game/world/world_session.rs`; Common `game/world/saving.rs`; Sim `save.rs` and `entity_nbt.rs`; Level `options_file.rs`; `crates/sunrise-game-data/src/block_entity_nbt.rs`, `crates/sunrise-world/src/region.rs`, `crates/sunrise-world/src/datafix/`, `crates/sunrise-core/src/nbt.rs` |
| Input | Client `game/runtime/window_handler.rs`, `game/interface/play_keys.rs`, `game/interface/play_input.rs`, `game/interface/pad/`, `game/interface/pointer_capture.rs`; Input `keybinds.rs`, `keymapping.rs`, `mouse.rs`, `interaction_input.rs`, `gamepad.rs`, `clipboard.rs`; Shell `osk.rs` |
| Audio | Render `audio.rs` (mixer), `sound_engine.rs`; Shell `music.rs`, `ambience.rs`; Client `game/interface/music.rs`, `game/interface/subtitle_hud.rs`; Level `sound_events.rs`, `audio_capture.rs`; Server `game/server_side/server_effects.rs` (sound capture for clients) |
| Resource packs | Render `packs.rs`, `packs/`, `pack_screen.rs`, `atlas_sources.rs`, `model_library.rs`, `font.rs`; Shell `mobs/cem.rs`, `mobs/cem_anim.rs`; Client `game/world/packs/mod.rs`; `crates/sunrise-game-data/src/lang.rs`, `crates/sunrise-assets/`, `crates/sunrise-optifine/` |
| Agent control | Sim `control.rs` (socket); Shell `bin/sunrise-ctl/`; Client `game/runtime/control.rs`, `game/runtime/agent/mod.rs`, `game/runtime/events.rs`, `game/runtime/ui_control.rs` ([control protocol](agent-control.md)) |
| Mods | Server, Client and Common each have `game/host/mod.rs` and `game/native_hooks/fire.rs`; Server `game/modding/mods/`, `game/modding/native_goal_ticks/mod.rs`; Sim `mod_content.rs`; Render `mod_list.rs`. See [Mod API](../AGENTS.md#mod-api-the-clean-break) and the crate map above. |
| Sunrise extras, settings | Render `extras.rs`, `graphics.rs`, `settings.rs`; Client `game/interface/extras.rs`, `game/interface/extras/`, `game/interface/options.rs` |

## Server game, client game, common state, and shell

- The gameplay crates declare their types in their own `src/game.rs` files. `ServerGame` and `ClientGame`
  each own a `CommonGame` as `self.common` and implement `SideGame` for shared extension traits. Each side's common
  state includes `Resources` (`res`, tables such as blocks and items), `PackResources` (`pack`), and the
  side's world data. Look up an extension method in common as well as on the concrete side.
- Server and Client declare side modules in `game/server_side.rs` and `game/client_side.rs` respectively.
  Look for the concrete tick entry points in the subsystem table, then search the owning crate with
  `rg -n 'fn tick_<thing>|fn <verb>_<thing>'`. The shell calls the side entry points and gives the window a
  server-start callback. `crates/sunrise-game/src/main.rs` is the thin executable and carries the
  `GAME_IDENTITY` marker for launcher imports.
- `ExecutionRole::{Client, IntegratedServer, DedicatedServer}` lives in Common `execution_role.rs`.
  Use `is_logical_server()` or `is_dedicated_server()` for role-specific behaviour. The integrated server
  can also set `options.dedicated`. On the client, `remote` tracks the connection independently of the role.
- Server `game/network/lan_actions/turns_server.rs` runs a guest's packet or tick through `guest_turn`,
  putting that guest's player state in place and restoring the previous state at exit. `with_player_swap`
  is the command and fixture entry point. `game/world/levels.rs` selects the active dimension and parks
  the other levels. The block log, level events and entity tracker propagate results to each client.

## Single player runs on a server thread

The shell's `crates/sunrise-client/src/cut_layout/game.rs` passes `serve_integrated` to the client startup.
Client `game/world/integrated_client.rs` starts the thread and joins through an in-memory connection when
ready. Server `game/world/integrated.rs` opens the world and runs the server loop, with a level per dimension
in `game/world/levels.rs`. The window ticks its client view and applies packets.

Single player, LAN guests and dedicated players all use server gameplay. For changes to packets, tracking,
guest turns or thread startup, exercise the affected connection with its harness:

```sh
cargo run --profile fast -p sunrise-game -- --resources .local/sunrise-client/26.3 --world T
python3 tools/lan_e2e.py --check <name>
python3 tools/parity.py dedicated_server server_entities server_player_damage
```

## Where a type or symbol really lives

| Looking for | Real home and lookup |
|---|---|
| Mod API host traits, hooks, types and limits | `crates/sunrise-mod-vocab/src/host/` and `crates/sunrise-mod-vocab/src/hooks/`. `#[host_area]` generates handle methods from the hidden backend methods. Search `rg -n 'fn <name>' crates/sunrise-mod-vocab/src/hooks` for hooks or `rg -n 'pub const ' crates/sunrise-mod-vocab/src` for limits. |
| Mod namespace authority and bare IDs | `crates/sunrise-mod-api/src/load_state.rs` and `crates/sunrise-mod-api/src/parts/owned_namespaces.rs` (`declaration_id`). Bare declarations bind to the primary mod ID. |
| Generated host forwarders and `fire_<hook>` | Each gameplay crate's `build.rs` calls `sunrise-mod-api-gen`. See the includes in `game/host/mod.rs` and `game/native_hooks/fire.rs`. Server `game/modding/native_goal_ticks/mod.rs` defines `GoalCx` and includes its generated view. |
| `Dim` and `EXTRA_DIMS` | Common `game.rs`. Server `game/world/levels.rs` owns how the game selects and ticks its dimension state. |
| Level views | Common `game.rs` defines `GameLevel<'w>` and `with_level` for `LevelAccess`; Server `game/mobs/natural_spawning.rs` has a separate `GameLevel<'g, 'a>` for spawning. |
| Command state and chat UI | Common `game/interface/chat_common.rs` (`WorldCommandState`); Client `game/interface/chat.rs` (`ChatUiState`). |
| Block entity render and tick state | Render `block_entity_anim.rs` (`BlockEntityAnims`); Level `block_entity_ticks.rs` (including `gateway_servers` and `conduit_servers`). Look up re-exports in Shell `client_lib.rs`. |
| `HostSide` selection and `ExecutionRole` | Common `game/runtime/execution_role.rs` and `execution_role.rs`; each side implements `host_side` in its side module. |
| Packet enums, `EntityStore` and `LevelBodies` | `packet_enum!` in `crates/sunrise-protocol/src/packets/`; `EntityStore` (identity, position, riding) in `crates/sunrise-sim/src/store/entity_store.rs`; `LevelBodies`, one typed column per family keyed by the store's `EntityKey`, is declared inside the `level_bodies!` macro in Common `game/entities/resident_state.rs`. |
| Engine UI and extension hooks | [UI kit](ui-kit.md) for internal UI and `crates/sunrise-hooks/src/` for platform extensions. Mod UI lives in `crates/sunrise-mod-vocab/src/client/` and `crates/sunrise-mod-vocab/src/host/`. |

## Moving or renaming code

- **Module reachability:** update the owning crate's declarations, including `#[path]` and `include!()` edges,
  and preserve the gates on declarations and re-exports. Use `python3 tools/ci/check_unreached_sources.py`.
- **Port map:** update `tools/port_map/*.tsv` to point to the file with the function body. Use
  `python3 tools/ci/check_port_map_paths.py --refresh` to prune resolved entries from
  `tools/ci/port_map_known_stale.txt`.
- **Ignored tests:** update the package, target and full module path in `tools/ci/ignored-tests/` and
  `tools/ci/ignored-test-exceptions.json` when they change. See `SHARDS` in `tools/ci/ignored_shards.py` for
  the packages run by the daily shards. Run `python3 tools/ci/check_ignored_test_rows.py`.
- **Test scope and areas:** check external source reads in `tools/ci/test_scope.py` (`READERS`, `SCANNED`,
  `NOT_READS`), and update `tools/test_areas.toml` for path globs and game-boot tests. Run
  `python3 -m unittest tests/test_ci_test_scope.py tests/test_test_areas.py`.
- **Mod API forwarders, loops and replacements:** keep generated host forwarders resolving to the intended
  side's implementation. Preserve published `#[sunrise_loop]` bindings such as `block_entities.tick`
  (Server `game/blocks/block_entity_ticks.rs`). The staging code in `crates/sunrise-mod-api-gen/src/replace.rs`
  discovers eligible gameplay functions and `#[replaceable]` functions below gameplay. SDK internal
  exports are listed separately in `crates/sunrise-mod-api-gen/internals.txt`. Check the targets and paths in
  `tools/ci/fn-replace-check/` and `crates/sunrise-mod-vocab/behaviours/`, then compare the SDK surface.
- **Parity and source readers:** keep each fixture test as a single call to a `run_<test>()` helper.
  Check the dispatcher in `crates/sunrise-parity-fixtures/build.rs` and regenerate its manifest with
  `python3 tools/ci/parity_fixtures_manifest.py` when the shell manifest changes. Search `tests/`,
  `tools/` and `docs/modding/src/concepts/native-route/` for the old path and symbol before moving them.
