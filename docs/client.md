# The client (mandrake-client)

`crates/mandrake-client` is the game: window, input, camera, menus, sound, drawing and network play,
around one deterministic simulation (`mandrake_sim::Simulation`, `mandrake_tfl_sim::TflSim` for The
Fallen Lords, or `mandrake_m3_sim::M3Sim` for Myth III). It is a **library**, so the browser runs
the same code (see [web.md](web.md)).
`src/main.rs` is the native start: it handles `--check-preset` early (without touching config or
opening a window), aligns the portable config directory with `--conf` via
`user_dirs::extract_conf_arg` / `user_dirs::init_from_conf`, raises the open-file descriptor limit
(`raise_nofile_limit()`), installs the tee log writer (mirroring logs to `logs/` and stderr) and
panic hook (`crash_report::install_panic_hook()`), then calls `mandrake_client::run` with
`mandrake_client::parse_command_line`'s arguments: the command line with the settings file's
`[display]` keys for the flags it doesn't give (`conf::parse_args`).

## Startup (`src/lib.rs`, `run`)

`run(args)` decides what kind of run this is, in this order:

1. **Which game.** `tfl_game::chosen_game(&args)` returns `mandrake_tag::tfl::Game`. It is `Myth2`,
   `Tfl`, or `Myth3`, from `--game`, from `--m3-data` or `--archive .../tags/small.tag` holding
   Myth III data, from a `--replay` that is a TFL film, or from a `--tfl-data` folder that holds
   TFL data; with nothing deciding it, Soulblighter (nothing asks). A TFL run continues in
   `tfl::shell::run_tfl` and its window, `tfl::shell::TflApp`. A Myth III run continues in
   `m3::shell::run_m3` and its window, `m3::game_scene::M3WindowApp` (see [myth3.md](myth3.md)).
   Both share the shell, controls, settings, and audio mixer with Myth II.
2. **Tool exits.** `--write-default-conf` writes the shipped settings file and exits;
   `--check-preset PATH... [--strict]` validates unified `*.preset.toml` / `.lighting.toml`
   sidecar files (`conf/presets.rs`) without opening a window and exits. (Before it, `conf::migrate`
   builds `mandrake.toml` from the old per-kind files once, and `conf::set_in_use` records the
   `--conf` file for what the client writes.)
3. **The menus.** `args::wants_menu`: no map, film, network address or tool named, or `--session`.
   This calls `app::shell_menu::run_menu`, the full game: main menu, campaign, saved games, films
   and multiplayer, driven by `mandrake_session::Session` (see [interface.md](interface.md)).
4. **A direct network game.** `--net-host PORT` or `--net-join HOST:PORT`. `net_game::host_and_wait`
   or `join_and_wait` runs the pregame before any window opens. Then
   `startup::start_network_level` and `app::window::run_network_window`. With `--headless`,
   `net_game::run_headless_host`/`run_headless_join` play with no window.
5. **A direct map or film.** `--mesh`, `--play MESH` or `--replay FILM`. `startup::start_game` loads
   it (`Startup`), then:
   - `headless_run::run_headless` if `--headless` or `--screenshot` was given;
   - otherwise `app::window::run_window`.

At exit, `interface_config::save_at_exit` writes back `status_bar_visible` and `control_bar` (see
[configuration.md](configuration.md)).

**Finding the game.** The command line names the tag archive with `--archive` (for example
`<Myth II>/tags/small install`). The game folder is the archive's grandparent. Around the archive
the client finds:

- the other `tags/` archives;
- `plugins/`, ordered as the original game orders them (`mandrake_tag::tag_files`);
- `recordings/` (films);
- `saved games/`;
- `cutscenes/`;
- `preferences/`.

`--plugin NAME` loads an installed Myth II or Myth III plugin (repeatable). Loose tag files under
`local/` overlay on top of base archives, patches, and active plugins by default in single-player
(Myth II and Myth III); pass `--no-local` to disable `local/` overrides in single-player. General
`local/` overrides are always disabled in multiplayer games and film replays to preserve
determinism (in Myth II, `local/formations/` is still read in live multiplayer unless `--no-local`
or `--formation-addon stock` is passed, since formation definitions are broadcast on tick 1;
client-side `local/observer constants/` is likewise read unless `--no-local` or an explicit
`--camera-addon` choice is passed). Type-6
enhancement packs (detail textures, HD sprites) are
auto-discovered and ranked against active plugins (`map_load::enhancement_packs_for_plugins`) so
conflicting detail texture packs resolve cleanly, or pinned explicitly with `--enhancement-packs` /
`[display] enhancement_packs`. A film names its own plugins. All game-file reads go through
`game_files.rs` to the global `mandrake_common::game_vfs()`, which is the disk natively and an
in-memory file system in the browser.

The client writes into the game folder in only two places, as the original game does: films go
into `recordings/` and saves into `saved games/`. It never writes the original game's preference
files. Its own settings live in the user's config folder.

**Loading a map** (`startup.rs`, `map_load.rs`):

- `map_load::load_mesh_and_texture` resolves the `mesh` tag and its landscape (`.256` collection).
  It is given a `MeshQuery` built from a film, from `--mesh` or from the session.
- The sim is built from the film header or from a solo or network game description
  (`Simulation::from_film`, `solo_game`, ...).
- `start_camera` places the observer where the map starts it.

## The window: shell and scenes

- `app::shell::Shell` is the winit `ApplicationHandler`, and it lives as long as the process.
  `ShellHost` owns the window, the wgpu device and surface (`ShellGpu`), the audio device,
  fullscreen, the frame cap (`app::fps_cap`), vsync, the screenshot key and the window title.
- The game inside the window is a `GameScene` (`app/game_scene.rs`), which also exposes
  `game_tick()` across Myth II, TFL, and Myth III so the hang watchdog (`app/guard.rs`:
  `HangPhase`, `PhaseGuard`, `enter_phase`, 20 s `HANG_SECS` threshold) can report the active
  phase and game tick if a frame stalls. The shell gives the scene the input it doesn't handle
  itself, and calls it once per frame. There are three implementations:
  - `app::myth2_scene::Myth2Scene`: Myth II's menus (`app::shell_menu::Menu`) and its current map
    (`app::ClientApp`). Loading between them is run by `app::shell_game::LoadFlow`.
  - `tfl::shell::TflApp`: The Fallen Lords.
  - `m3::game_scene::M3WindowApp`: Myth III: The Wolf Age (see [myth3.md](myth3.md)).
- `ClientApp` (`app/mod.rs`) is **one loaded map**: the sim, the film being replayed or recorded,
  the camera, the selection, the HUD, the sound and the GPU state (`myth2_rig::Myth2RenderRig`). Its
  behaviour is split into one file per job, each with its own `impl ClientApp`:

  | File | Job |
  |---|---|
  | `app/tick.rs` | ticks |
  | `app/input.rs` | input |
  | `app/orders.rs` | commands to units |
  | `app/camera.rs` | camera |
  | `app/sound.rs` | sound |
  | `app/gpu.rs` | GPU setup |
  | `app/render.rs` | drawing |
  | `app/recording.rs` | films |
  | `app/save_game.rs` | saves |
  | `app/detach.rs` | giving units to a teammate |

## Ticks and frames

The simulation runs at **30 ticks a second** and the screen draws as fast as the frame cap allows
(240 fps is the goal). Each frame, `ClientApp::render_frame` first calls
`ClientApp::update_physics_and_simulation` (`app/tick.rs`), which runs these steps:

1. **Network poll** (`poll_network`): in a network game, the commands stamped by the host go into
   the sim.
2. **Input polls at 30 Hz.** A wall-clock accumulator (`physics_accumulator`, capped at 0.25 s per
   frame) runs one input poll per 1/30 s that has passed. Each poll does the same as the original's
   `process_action`:
   - reads the polled action and the held bindings;
   - runs the tutorial's input filter (`local_input::sniff_polled_action`);
   - steps the camera (`step_observer`) and the mouse selection state machine (`step_selection`,
     `selection_input`);
   - dispatches key presses (`dispatch_press`).
   Orders become sim commands through `app/orders.rs`, which uses the sim's `queue_local_*`
   functions. They are stamped one tick ahead, as in the original engine.
3. **Game ticks.** `tick_bodies(polls)` turns polls into ticks through `game_speed::GameSpeed`. The
   speed can be stopped, 1/16x up to 64x, or paused. In a network game the gate of the network
   endpoint decides instead. Each tick runs `game_tick`, which steps the sim, replays a film's
   commands or records the local ones, and plays the tick's sounds and effects.
4. **After the ticks**: particles, local projectile effects and the map's sound
   (`MapSound::update`, which counts polls rather than ticks).
5. **The interpolation fraction.** `CameraControl::motion_fraction(tick, now_ms, speed)` returns how
   far the frame is between the last tick and the next. It restarts at 0 with every tick and runs to
   1 over one tick's length at the current speed. It holds while the game is stopped. It is turned
   into a 16.16 value by `object_history::frame_fraction` and stored with
   `UnitAnimator::set_fraction`.
6. **The camera** is interpolated in one of two ways:
   - When a map action controls the camera, `interpolate_observer` is used.
   - Otherwise the render camera is `Camera::interpolate(prev_camera_state, alpha)`, where alpha is
     the accumulator's fraction of a poll. `prev_camera_state` is saved before each poll.
   The camera shake is applied after that.

**Object interpolation** (`object_history.rs`, `unit_anim.rs`). Before each tick the client keeps a
copy of every moving object's motion: the unit animator's `record_history` for units, and
`mandrake_sim::Simulation::drawn_projectile_views` for projectiles. Each frame draws
`ObjectMotion::interpolated(history, live, fraction)`, which moves position and facing from the
copy toward the live state. Objects created in the last tick have no copy and are drawn at their
live state. The live state is the original's rule: a frame at fraction 65536 shows the live state.
This happens only in the drawing; **the sim never sees the fraction.** Headless runs draw at
`--frame-fraction` (0 by default, the first frame after a tick).

Then `render_frame` draws the world (see [rendering.md](rendering.md#the-clients-frame)).

## Input and controls

- **Keys.** `controls.rs` wraps `mandrake_conf::controls` to map keys to `controls::ControlAction`
  through `Controls`. The defaults are the original game's "Right Handed" set, and the user's
  `[controls]` table in `mandrake.toml` is merged over them (see
  [configuration.md](configuration.md#controls-controls)). `HeldKeys` tracks the keys that are down.
  `Controls::keyboard_axes`, `edge_scroll_axes` and `WheelState` turn keys, screen edges and the
  wheel into `ObserverAxes` for the camera. Most actions carry the original game's action id
  (`ControlAction::engine_id`), which is what the sim's input sees.
- **Mouse.** `selection_input.rs` is the original selection state machine:
  - a click selects, and a double-click selects all of a type;
  - Shift adds;
  - a drag becomes a band selection;
  - a right drag is a facing gesture.

  Setting `modern_mouse_controls = true` under `[controls.options]` (or `[tfl.controls.options]`, also available in the launcher's Controls tab and live via `camera.modern_mouse` in the settings console) switches to modern RTS mouse controls across Myth II, TFL, and Myth III: left click/drag selects and band-selects units (double left-click floods same-type units; left click also confirms explicit Attack Ground / Special Ability targeting), while right click moves/attacks/picks up (double right-click focus-fires) and right drag sets facing. In Myth III, right-dragging with no commandable units selected still orbits the camera.

  `picking.rs` and `mandrake_view::mesh_pick::pick_ground` find the unit or ground under the cursor.
  `attack_click.rs`, `move_marker.rs` and `selection_rules.rs` handle attack clicks, the move
  markers and who may be selected. **Shift+drag** on the overhead minimap dynamically resizes it
  (`minimap.rs`: `begin_resize`, `resize_drag`), matching the original 1.8.5 engine.
- **Window input** (`app/input.rs`): turns winit events into key presses, held keys, mouse moves and
  wheel notches. It routes the pointer to the HUD, dialogs or map. Keys that open dialogs become
  `DialogAsk` values for the session. At the main menu, Shift+click New Game unlocks all campaign
  missions and **Shift+Ctrl+click New Game** unlocks all missions including secret missions across
  Myth II, TFL, and Myth III.
- **Not in the sim.** Some things are local only: chat (`console.rs`), the drop-down settings
  console (`dev_console/`, toggled with **`Shift+Backquote` (`~`)** across Myth II, TFL, and Myth
  III — plus **`F8`** to close or toggle when `F8` is not bound to `show_key_bindings` — without
  colliding with plain `Backquote` `clear_selection`), the score table, the
  frame rate display, screenshots, fullscreen, the interface zoom (Ctrl +/-, persisted to
  `mandrake.toml` and synced with any existing `ui_scale`), and quitting (`quit`, default `Ctrl+Q`;
  Escape pauses, as in the original game).

## In-game settings console (`dev_console/`)

Pressing **`Shift+Backquote` (`~`)** (or **`F8`** when `F8` is not bound to `show_key_bindings`)
toggles a floating dark TUI settings console rendered
below the top status bar through `OverlayRenderer` and the game's own `FontFamily`
(`dev_console/{mod,cvar,host_common,render}.rs` and `dev_console/commands/`), shared across Myth II, The Fallen Lords, and Myth
III (`app/dev_console_host.rs`, `tfl/dev_console_host.rs`, `m3/dev_console_host.rs`), with
semantic log output, hairline-framed prompt, and compact game/map/mode footer status. The console
is strictly client-side and never mutates simulation state, RNG, or stamped commands.

- **Editing & navigation:** Tab completion (commands, cvars, and bool/enum value choices), Up/Down
  command history, Left/Right/Home/End/Backspace/Delete/`Ctrl+U`/`Ctrl+K`/`Ctrl+W`/`Ctrl+L`, and
  PageUp/PageDown/mouse-wheel scrollback. `Escape` or `F8` closes the console.
- **Commands:** `help [cmd_or_cvar]`, `list [prefix]`, `find <substring>`, `get <cvar>`,
  `set <cvar> <value>` (or Quake-style `<cvar> [value]`), `toggle <cvar>`, `reset <cvar|all>`,
  `save` (format-preserving patch to `mandrake.toml` via `mandrake-conf`), `preset.dump` (prints a
  ready-to-paste `*.preset.toml` snippet for the active map's lighting/sun/fog/water overrides),
  `stats`, `stream.stats` (live `AssetStreamer` / `BudgetedUploadQueue` telemetry), `plugins`,
  `plugins.reload` (available in menus/lobbies; hot-mounts newly installed plugins and refreshes the
  catalog, audio/art caches, films, saves, and lobby lists without restarting; refused while a map is
  active), `plugins.registry [status|url <URL>|auto on|off|refresh]` (inspects or updates `[plugins]`
  and saves to `mandrake.toml`), `plugins.peer_uploads [status|on|off]` (toggles `[plugins]`
  `allow_peer_uploads` and updates an active host lobby live), `invite.link <host[:port]> <room>` (prints shareable `https://` and
  `mandrake://` invite links), `invite.join <mandrake://...>` (validates a deep link and joins when
  in menus or prints join details), `sync_status`, and `clear`.
  The console also attaches to the front-end menu scene (`Menu` / `Myth2Scene`).
  Live streaming controls (`stream.enabled`, `stream.budget_mb`) toggle async streaming and adjust
  the per-frame GPU upload budget at runtime across Myth II, TFL, and Myth III.
- **Built-in cvars:** `display.*` (`night_brightness`, `ui_zoom`, `fps_cap`, `frame_budget`),
  `render.*` (`sampling`, `sprites`, `lighting`, `sun_shadows`, `fog`, `water`, `fire`, `ao`,
  `ao_radius`, `ao_strength`, `resolution_scale`), `lighting.*` (`sun_azimuth`, `sun_elevation`,
  `sun_intensity`, `sun_shadow_strength`, `sun_softness` for contact-hardening PCSS sun shadow
  penumbra softness in `0.0..=3.0`, also emitted by `preset.dump`), `fog.*` (`density`, `height`),
  `water.*` (`swell_height`, `swell_wavelength`, `swell_steepness`, `shore_waves`),
  `audio.*` (`volume`, `sound_3d`, `hrtf`, `reverb`), `camera.*` (`edge_scroll`, `confine_cursor`,
  `mouse_wheel`, `modern_mouse` persisted to `[controls.options]` / `[tfl.controls.options]`
  `modern_mouse_controls`), and `stream.*` (`enabled`, `budget_mb`).
- **Startup flag:** `--console-open` opens the console on launch (and draws it in headless
  screenshots).

## Camera (`camera_control.rs`, `mandrake_view::camera`)

- **The observer.** The camera is the original game's observer: a point on the ground with facing,
  zoom and pitch, moved by `ObserverController` with the original's physics constants
  (`myth_observer`). `CameraControl` holds the scripted camera moves of map actions, the camera
  shake, the map's limits (`set_mesh_limits`) and the motion clock (`MotionClock`).
- **Rendering it.** `Camera::from_myth_observer` turns the observer into a 3D eye, using the
  original's projection (`MYTH_HALF_FOV_DEG`).
- **Overrides.** `--zoom`, `--yaw`, `--pitch`, `--target-x` and `--target-z` replace it with an
  orbit camera. `--observer X,Y,FACING,ZOOM` places the original observer.

## Films and saves

- **Recording.** Every live game is recorded (`app/recording.rs`). The film is written to the game
  folder's `recordings/` under the last recording's name, as the original game does. It is written
  again every `CHECKPOINT_TICKS` (30 s of game time) and at the map's end. **Save Film** names a
  copy. The training map is not recorded.
- **Replay.** `--replay FILM` replays a film. A bare name is looked up in `recordings/`. During
  film playback in Myth II, TFL, or Myth III, pressing **`F10`** toggles the **Film Theater replay
  HUD** (`replay_hud/{mod,host,cache,render,stats}.rs`, wired by `app/replay_theater.rs`,
  `tfl/replay_theater.rs`, and `m3/replay_theater.rs`): play/pause, `0.25x`–`16x` speed presets
  (`SPEED_PRESETS`), timeline scrubbing backed by copy-on-write simulation checkpoints, and a live
  Army/Kill-Feed overlay (`AliveUnitTracker`).
- **Saved games** (`app/save_game.rs`). A save is a film plus a snapshot. Loading replays the film
  to the save point, then restores (`ClientApp::restore_step`, `finish_restore`).
- **Quicksave** (F5 or F12) writes "Quicksave 1" through "Quicksave 5" in turn.

The film format and replay rules are in [films.md](films.md) and [session.md](session.md).

## Network & metaserver play (`net_game.rs`, `app/shell_net.rs`, `metaserver.rs`)

- **From the menus.** The session's `NetRequest`s go to an `mandrake_net::endpoint::Endpoint`, which is a
  joiner or a host, polled once per frame. Metaserver requests drive
  `mandrake_net::metaserver::client::MetaserverClient` (for Myth II in `metaserver.rs`, TFL in
  `tfl/metaserver.rs`, and Myth III in `m3/metaserver.rs`), supporting type-7 server plugins
  (`--metaserver-plugin`), custom login hosts or WebSocket bridge URLs (`--metaserver-host`),
  direct startup room/join/host launch flags (`--metaserver-room <ROOM_ID>`,
  `--metaserver-join-host <USER_ID>`, `--metaserver-join-game <NAME>`, `--metaserver-host-game`,
  and `--metaserver-guest`, resolved via `build_metaserver_startup_target` and
  `resolve_startup_connect_action` across Myth II, TFL, and Myth III using transient guest or saved
  credentials — falling back to `[net.metaserver]` for TFL and Myth III when targeting the same
  host, or opening the login screen with the startup target armed when a password is needed),
  reverse-connect proxy peers with `is_private_or_special_ip` SSRF filtering, scoring, and chunked
  film uploads.
- **Direct & `mandrake://` invite links (`invite.rs`).** `--net-host PORT` with `--net-map`,
  `--net-game-type`, `--net-time-limit`, `--net-players`, `--net-coop` and `--net-password` hosts a
  game. `--net-join HOST:PORT` joins one. `--open-url mandrake://...` parses and validates invite
  links via `mandrake_conf::InviteTarget`, prompts the player with a confirmation dialog before
  making any network request or connection, resolves `mandrake://join/<host>/<room>` over HTTPS with
  `SsrfSafeResolver` (with `--allow-insecure-invite-http` strictly for loopback development), and
  enters the TCP/IP join flow for `<host>:<port>`. `--room CODE` joins `/myth2-ws?room=CODE` on
  startup in the browser build.
- **Player identity.** The player's name, team and colours come from `[net]` / `[net.tfl]` (and
  metaserver credentials/room state from `[net.metaserver]` / `[net.tfl.metaserver]`), persisted in
  `net_profile.toml` beside the active config file (`settings::user_net_profile_path`) so switching
  graphics presets keeps the multiplayer profile intact, or `--net-name`. On first run, existing
  Myth II networking and metaserver settings are imported read-only from `preferences/`
  (`mandrake_conf::myth2_net_prefs`), legacy `mandrake.toml` entries are migrated automatically,
  credentials are redacted from `Debug` output, and `net_profile.toml` is written atomically with
  `0600` permissions on Unix (`config_store::write_replacing_private`).
- **Missing plugins, peer transfer & curated registry auto-fetch (`net_game_download.rs`, `plugin_fetch/`).**
  Dedicated-server direct transfers use `net_game_download.rs` (disk staging natively, verified
  in-memory `MemoryVfs` insertion into `/game/plugins/` via `web::insert_game_file` on `wasm32`) within `mandrake.toml`'s
  `[display]` limits. For multiplayer lobbies, Metaserver rooms, and Saved Films referencing plugins
  not present in `plugins/`, `plugin_fetch/{mod,http,resolve,install,wasm,console}.rs` queries direct
  peer hosts first via the `M2PT`
  side-channel (when joining a Mandrake host or Metaserver game with `port != 0`) and falls back to
  the configured HTTPS registry manifest (and optional `<config_dir>/plugin-registry.toml` sidecar +
  file cache); browser builds query same-origin `/plugins/<8-hex>` and `/api/plugins/<8-hex>`. Both
  paths enforce HTTPS + `[plugins]` `allowed_hosts` on registry/HTTP URLs and redirects, block
  private/special DNS IPs via `SsrfSafeResolver`, always require explicit player confirmation
  (`PluginFetchModal::Confirm`) before downloading, stream bounded downloads, refuse stock/patch
  archives and path-traversal or overwrite targets, verify SHA-256 + `TYPE_PLUGIN` headers and
  checksums via `install_staged_myth2_download_with_options(..., allow_overwrite = false)`, and call
  `Menu::refresh_plugins` to hot-mount and resume the blocked join or replay immediately. Host-side
  peer sharing is strictly opt-in via `--allow-peer-plugin-uploads`, `[plugins] allow_peer_uploads`,
  the launcher Plugins tab toggle, or `plugins.peer_uploads on`.
- **During play.** A network game pauses only by a stamped command. A dialog doesn't pause it.

The wire protocol is in [networking.md](networking.md).

## Pre-game launcher (`mandrake-launcher`) & opt-in bug reporting

The companion `eframe`/`egui` binary `crates/mandrake-launcher` configures and launches `mandrake`
without modifying the original game's files:

- **Appearance & UI scaling (`launcher_state.rs`, `theme.rs`, `app/chrome.rs`,
  `app/advanced_tabs.rs`):** persists launcher theme (`[launcher] theme` = `system` / `light` /
  `dark`, CLI `--theme`) and UI scale (`[launcher] ui_scale` = `75..=200` percent, default `100`,
  CLI `--scale PCT` accepting `75%`–`200%` or `0.75`–`2.0` and forwarded across self-update
  relaunches) in `launcher.toml`. Adjustable from the header controls, the Advanced tab's
  Launcher Appearance section, or `Ctrl`+`+`/`=` / `Ctrl`+`-` / `Ctrl`+`0` (suspended during
  Controls key capture).
- **Self-updater (`updater.rs`):** checks GitHub Releases on startup (`fetch_latest_release`,
  `parse_github_release`) with a dismissible update banner and modal, verifies downloads against
  `SHA256SUMS.txt` (`lookup_sha256sum`, `verify_sha256_digest`), installs platform archives in place
  (`install_linux_tar_gz`, `install_windows_zip`, `install_macos_zip`), and relaunches.
- **Myth II Controls import (`controls.rs`):** imports keybindings and mouse/control options
  read-only from an existing Myth II installation's `preferences/input` file
  (`mandrake_conf::myth2_input_prefs::parse_myth2_input_prefs`, `load_myth2_input_prefs_file` with
  a `64 KiB` bounded regular-file read) into `[controls]` in `mandrake.toml`.
- **Plugins & Mod Manager (`plugins_tab/`, `mod_install.rs`, `zip_extract.rs`,
  `plugins_tab/registry.rs`):** manages Myth II, TFL, and Myth III plugins with named profiles,
  safe ZIP/file installation backed by `mandrake_common::zip::ZipArchiveReader`, `[plugins]`
  `auto_fetch` toggle, and a curated plugin registry browser that verifies SHA-256 and archive
  checksums before installing into `plugins/`.
- **Community preset sync & inspector (`presets_sync.rs`):** fetches `index.json` and matching
  `*.preset.toml` sidecars (`sync_plugin_presets`) into `<config_dir>/presets/synced/` and displays
  active preset sources and overrides (`discover_plugin_preset_info`) in the Plugins tab.
- **TFL Sprite Cache Manager (`tfl_sprite_cache.rs`):** inspects, pre-builds, rebuilds, or clears
  the RIFE v4.6 TFL locomotion sprite interpolation cache before launching.
- **Invite URI Scheme Registration (`uri_register.rs`):** per-user registration and status checks for
  `mandrake://` links in the Advanced tab (Linux `~/.local/share/applications/mandrake-url-handler.desktop`
  + `xdg-mime`, Windows `HKCU\Software\Classes\mandrake`, macOS `Info.plist` `CFBundleURLTypes`).
- **Opt-in bug/crash reporting (`bug_report.rs`, `app/report_modal.rs`, client `crash_report.rs`,
  `mandrake_common::report`):** captures fatal crashes or manual reports with automatic redaction
  of usernames, home paths, and IPs, full payload preview, offline bundle export, and optional
  submission to `mandrake-reports`.

## Headless runs

`--headless` runs without a window (`headless_run.rs`, `headless.rs`, `headless_render.rs`,
`headless_video.rs`). It ticks the sim `--ticks` times with scripted input, then renders one frame
to `--screenshot` (or a multi-frame MP4 video to `--capture-video` over `--capture-range`) through
the shared `Myth2RenderRig`, if requested. The scripted input comes from these options:

- `--select-team` and `--select-unit`, which select units;
- `--band-drag`, a band selection;
- `--mouse TICK:click=...`, mouse input;
- `--hud-click`, a click on the bars;
- `--place-unit`, which moves a unit before rendering;
- `--input-film`, which plays a film's commands as the player's input.

`--film-report FILE` writes the sim's random draws and the game's end for comparison tools.
Headless runs read no user settings unless they are named on the command line, so their output is
the same on any machine.

At the end of a map, the client fades to black and prints the full carnage report (teams, players,
kills and losses) on **stdout**. Everything else goes to stderr.

## Settings and user files

| Where | What |
|---|---|
| beside `mandrake` executable (or `<config>/mandrake/` via `user_dirs::config_file`, aligned to `--conf` when passed) | `mandrake.toml` (all settings), `net_profile.toml` (multiplayer identity & metaserver profile, `0600` on Unix), `launcher.toml`, `plugins.toml`, `progress.txt`, `m3-progress.txt`, `tfl/`, `downloads/`, `logs/`, `crash/` |
| `$XDG_DATA_HOME/mandrake/cutscenes-hd/` | optional HD cutscenes |
| `$XDG_CACHE_HOME/myth2/water-bed/` | enhanced-water river-bed cache |
| the pictures folder's `Screenshots` | screenshots |

`<config>` is `$XDG_CONFIG_HOME`, else `~/.config`, else `%APPDATA%` on Windows (existing files in
`<config>/myth2-sourceport/` migrate once via `mandrake_common::legacy_config`). Every key is in
[configuration.md](configuration.md).

## Module map (main files)

| Area | Files |
|---|---|
| Start | `lib.rs`, `main.rs`, `args.rs`, `startup.rs`, `map_load.rs`, `game_files.rs`, `tfl_game.rs`, `folder_picker.rs` |
| Window, scenes, menus | `app/shell.rs`, `app/guard.rs`, `app/game_scene.rs`, `app/myth2_scene.rs`, `app/shell_menu.rs`, `app/shell_game.rs`, `app/shell_net.rs`, `app/dev_console_host.rs`, `app/replay_theater.rs`, `app/window.rs`, `app/view_settings.rs` |
| One map | `app/mod.rs` (`ClientApp`), `app/tick.rs`, `app/input.rs`, `app/orders.rs`, `app/camera.rs`, `app/render.rs`, `app/gpu.rs`, `app/recording.rs`, `app/save_game.rs`, `app/detach.rs`, `myth2_rig.rs` (`Myth2RenderRig`) |
| Input | `controls.rs`, `controls_tfl.rs`, `local_input.rs`, `selection_input.rs`, `selection_rules.rs`, `picking.rs`, `attack_click.rs`, `game_speed.rs`, `key_bindings.rs` |
| Camera | `camera_control.rs`, `start_camera.rs` |
| What is drawn | `world_view.rs` (+ `world_view/myth2.rs`, `world_view/tfl.rs`, `world_view/pick.rs`), `world_assembly.rs`, `object_history.rs`, `unit_anim.rs`, `unit_billboards.rs`, `scenery.rs`, `scenery_billboards.rs`, `object_sprites.rs`, `projectile_local.rs`, `particles.rs`, `corpse.rs`, `effects.rs`, `fire_fx.rs`, `model_instances.rs`, `model_effects.rs`, `shadowgen.rs`, `sprite_manager.rs`, `sprite_interp.rs`, `asset_stream/` (`mod.rs`, `detail.rs`, `hd_sprites.rs`, `m3.rs`), `team_colours.rs`, `landscape_override.rs`, `fast_hash.rs`, `media.rs` (water drawing, not audio or video) |
| Passes and looks | `render_passes.rs`, `region_view.rs`, `fog.rs`, `lighting.rs` (+ `lighting/projectiles.rs`, `lighting/tfl.rs`), `water_bed.rs`, `water_ripples_input.rs`, `ui_scale.rs`, `window_surface.rs`, `win_hdr.rs` |
| Interface & replay HUD | `hud.rs`, `command_bar.rs`, `console.rs`, `dev_console/` (`mod.rs`, `cvar.rs`, `host_common.rs`, `commands/`, `render.rs`), `minimap.rs`, `interface_setup.rs`, `interface_state.rs`, `carnage_report.rs`, `scores.rs`, `unit_info.rs`, `replay_hud/` (`mod.rs`, `host.rs`, `cache.rs`, `render.rs`, `stats.rs`) |
| Sound and cutscenes | `audio_out.rs`, `map_sound.rs`, `app/sound.rs`, `app/menu_sound.rs`, `app/cutscene.rs`, `app/cutscene_hd.rs` |
| Settings & presets | `conf.rs` (+ `conf/layered.rs`, `conf/presets.rs`), `settings.rs`, `interface_config.rs`, `fog_config.rs`, `water_config.rs`, `config_store.rs`, `config_watch.rs`, `user_dirs.rs`, `crash_report.rs` |
| Network & metaserver | `net_game.rs`, `net_game_orders.rs`, `net_game_download.rs`, `net_game_save.rs`, `net_menu_common.rs`, `metaserver.rs`, `invite.rs`, `plugin_fetch/` (`mod.rs`, `http.rs`, `resolve.rs`, `install.rs`, `wasm.rs`, `console.rs`) |
| Tools | `headless_run.rs`, `headless.rs`, `headless_render.rs`, `headless_video.rs`, `video_capture.rs`, `screenshot.rs`, `film_report.rs`, `app/frame_budget.rs` |
| The Fallen Lords | `tfl/` (`mod.rs`, `shell.rs`, `game_scene.rs`, `scene/*`, `input.rs`, `headless.rs`, `metaserver.rs`, `replay_theater.rs`), `tfl_live.rs`, `tfl_input.rs`, `tfl_hud.rs`, `tfl_menu.rs`, `tfl_sound.rs`, `tfl_models.rs`, `tfl_objects.rs`, `tfl_net.rs`, `tfl_net_menu.rs`, and the other `tfl_*.rs` files (see [tfl.md](tfl.md)) |
| Myth III | `m3/` (`mod.rs`, `shell.rs`, `game_scene.rs`, `input.rs`, `headless.rs`, `scene.rs`, `scene/*`, `map.rs`, `skmd.rs`, `textures.rs`, `effects.rs`, `effects/*`, `enhanced_fire/*`, `ragdoll.rs`, `ragdoll/*`, `picking.rs`, `hud_sync.rs`, `recording.rs`, `net.rs`, `replay_theater.rs`), `m3_hud/` (`mod.rs`, `bitmaps.rs`, `gpu.rs`, `minimap.rs`, `strings.rs`), `m3_menu.rs`, `m3_menu_net.rs`, `m3_audio.rs` (see [myth3.md](myth3.md)) |
| Browser | `web.rs`, `clock.rs` |
